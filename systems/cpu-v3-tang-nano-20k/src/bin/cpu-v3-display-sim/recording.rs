//! Diagnostic capture for the live race using the linked application's input sampler.
use cpu_v3_tang_nano_20k::{
    input_device::{ControllerSnapshot, InputMode},
    system_sim::CpuV3SystemSim,
    GpuWorkerStats,
};
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::Path,
    time::Duration,
};

pub(super) struct Recording {
    segment: u16,
    entry: u16,
    returns: Vec<u16>,
    sample: usize,
    serial: u16,
    controls: u16,
    replay: Option<Vec<PadFrame>>,
    debug_words: Vec<(String, u16)>,
    pad: BufWriter<File>,
    axes: BufWriter<File>,
    events: BufWriter<File>,
    frames: BufWriter<File>,
    last_frame: Option<(u128, usize, u16)>,
    last_gpu: (u64, u64, u64, u64, u64, u64),
}

impl Recording {
    pub(super) fn open(
        artifact: &Path,
        output: &Path,
        replay: Option<&Path>,
    ) -> Result<Self, String> {
        let (segment, entry, returns) = sampler(artifact)?;
        let replay = replay.map(read_pad).transpose()?;
        let debug_words = debug_words(artifact)?;
        let create = |name| {
            File::options()
                .write(true)
                .create_new(true)
                .open(output.join(name))
                .map(BufWriter::new)
        };
        let mut capture = Self {
            segment,
            entry,
            returns,
            sample: 0,
            serial: 0,
            controls: 0,
            replay,
            debug_words,
            pad: create("input.pad").map_err(io_error)?,
            axes: create("input.axes").map_err(io_error)?,
            events: create("events.csv").map_err(io_error)?,
            frames: create("frames.csv").map_err(io_error)?,
            last_frame: None,
            last_gpu: (0, 0, 0, 0, 0, 0),
        };
        writeln!(
            capture.events,
            "event,wall_us,cpu_steps,vblank,input_sample,game_serial,submission,value"
        )
        .map_err(io_error)?;
        writeln!(capture.frames,
            "presentation,wall_us,interval_us,cpu_steps,cpu_steps_since_present,vblank,vblanks,input_sample,game_serial,gpu_submissions,gpu_completions,gpu_execute_us,gpu_wait_us,gpu_snapshot_us,gpu_preflight_us,gpu_merge_us"
        ).map_err(io_error)?;
        println!("Tank Racer recording to {}", output.display());
        Ok(capture)
    }

    // CPU V3 returns the held button mask in r0. The first live argument
    // after the receiver and frame pointer is the serial in r4.
    pub(super) fn before_step(
        &mut self,
        sim: &mut CpuV3SystemSim,
        started: std::time::Instant,
        steps: usize,
        submission: usize,
    ) -> Result<bool, String> {
        let cpu = sim.cpu();
        if cpu.code_segment() != self.segment {
            return Ok(true);
        }
        let pc = cpu.pc();
        if pc == self.entry {
            self.serial = cpu.registers()[4];
            self.controls = cpu.registers()[2];
            if let Some(replay) = &self.replay {
                let Some(sample) = replay.get(self.sample) else {
                    return Ok(false);
                };
                let [rx, ry, lx, ly] = sample.axes;
                sim.publish_input(Some(ControllerSnapshot {
                    mode: InputMode::Analog,
                    buttons_active_low: !sample.held,
                    left: [lx, ly],
                    right: [rx, ry],
                }));
            }
        } else if self.returns.contains(&pc) {
            self.sample += 1;
            let held = cpu.registers()[0];
            self.pad.write_all(&held.to_le_bytes()).map_err(io_error)?;
            // Controls starts with the ten-word Ds2State. Its axis words
            // hold the axes actually accepted by the application.
            let axes =
                [3, 4, 5, 6].map(|offset| cpu.memory(self.controls.wrapping_add(offset)) as u8);
            self.axes.write_all(&axes).map_err(io_error)?;
            self.event(
                "input",
                started.elapsed(),
                steps,
                sim.display_state().frame_index,
                submission,
                held,
            )?;
        }
        Ok(true)
    }

    pub(super) fn event(
        &mut self,
        event: &str,
        elapsed: Duration,
        steps: usize,
        vblank: u16,
        submission: usize,
        value: u16,
    ) -> Result<(), String> {
        writeln!(
            self.events,
            "{event},{},{steps},{vblank},{},{},{submission},{value}",
            elapsed.as_micros(),
            self.sample,
            self.serial
        )
        .map_err(io_error)
    }

    pub(super) fn present(
        &mut self,
        presentation: usize,
        elapsed: Duration,
        steps: usize,
        index: u16,
        submissions: usize,
        gpu: Option<&GpuWorkerStats>,
    ) -> Result<(), String> {
        let now = elapsed.as_micros();
        let (previous, previous_steps, previous_index) = self
            .last_frame
            .replace((now, steps, index))
            .unwrap_or((0, 0, 0));
        let current = gpu.map_or((submissions as u64, 0, 0, 0, 0, 0), |g| {
            (
                g.completed,
                g.execute_ns,
                g.wait_ns,
                g.snapshot_ns,
                g.preflight_ns,
                g.merge_ns,
            )
        });
        let last = std::mem::replace(&mut self.last_gpu, current);
        writeln!(
            self.frames,
            "{presentation},{now},{},{steps},{},{index},{},{},{},{submissions},{},{},{},{},{},{}",
            now - previous,
            steps - previous_steps,
            index.wrapping_sub(previous_index),
            self.sample,
            self.serial,
            current.0 - last.0,
            (current.1 - last.1) / 1000,
            (current.2 - last.2) / 1000,
            (current.3 - last.3) / 1000,
            (current.4 - last.4) / 1000,
            (current.5 - last.5) / 1000
        )
        .map_err(io_error)
    }

    pub(super) fn finish(&mut self) -> Result<(), String> {
        self.pad.flush().map_err(io_error)?;
        self.axes.flush().map_err(io_error)?;
        self.events.flush().map_err(io_error)?;
        self.frames.flush().map_err(io_error)?;
        println!("Recorded {} game input samples", self.sample);
        Ok(())
    }

    pub(super) fn halt(
        &self,
        sim: &CpuV3SystemSim,
        output: &Path,
        signal: u16,
    ) -> Result<(), String> {
        let words: std::collections::BTreeMap<_, _> = self
            .debug_words
            .iter()
            .map(|(name, address)| (name, sim.cpu().memory(*address)))
            .collect();
        let snapshot = serde_json::json!({
            "signal": signal, "input_sample": self.sample, "game_serial": self.serial, "words": words,
        });
        fs::write(output.join("game-halt.json"), snapshot.to_string()).map_err(io_error)
    }
}

struct PadFrame {
    held: u16,
    axes: [u8; 4],
}

fn read_pad(path: &Path) -> Result<Vec<PadFrame>, String> {
    let bytes = fs::read(path).map_err(io_error)?;
    if bytes.is_empty() || bytes.len() % 2 != 0 {
        return Err(
            "Tank Racer replay requires a nonempty sequence of little-endian u16 buttons".into(),
        );
    }
    let axes = match fs::read(path.with_extension("axes")) {
        Ok(axes) if axes.len() == bytes.len() * 2 => Some(axes),
        Ok(_) => {
            return Err("Tank Racer axis recording length differs from the button recording".into())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(io_error(error)),
    };
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
        .map(|(i, &row)| PadFrame {
            held: u16::from_le_bytes(row),
            axes: axes
                .as_ref()
                .map_or([128; 4], |axes| axes.as_chunks::<4>().0[i]),
        })
        .collect())
}

fn debug_words(artifact: &Path) -> Result<Vec<(String, u16)>, String> {
    let debug = fs::read_to_string(artifact.join("application.dbg")).map_err(io_error)?;
    let names = ["DRIVING_PHASE", "DRIVING_FRAME", "DRIVING_FIELD"];
    let mut words = Vec::new();
    for line in debug.lines() {
        if let ["global", name, "u16", word] =
            line.split_ascii_whitespace().collect::<Vec<_>>().as_slice()
        {
            if names.contains(name) {
                let address = u16::from_str_radix(word.trim_start_matches("0x"), 16)
                    .map_err(|e| format!("invalid Tank Racer global address: {e}"))?;
                words.push(((*name).into(), address));
            }
        }
    }
    Ok(words)
}

fn io_error(error: std::io::Error) -> String {
    format!("Tank Racer recording: {error}")
}

fn sampler(artifact: &Path) -> Result<(u16, u16, Vec<u16>), String> {
    let manifest = fs::read(artifact.join("application.build.json")).map_err(io_error)?;
    let manifest: serde_json::Value =
        serde_json::from_slice(&manifest).map_err(|e| e.to_string())?;
    let root = serde_json::json!({
        "cseg": manifest["target"]["code_segment"],
        "code_base_words": manifest["target"]["code_base_words"],
        "code": manifest["code"],
        "debug": manifest["debug"],
    });
    let mut result = None;
    for segment in
        std::iter::once(&root).chain(manifest["code_segments"].as_array().into_iter().flatten())
    {
        let path = |field| -> Result<_, String> {
            Ok(artifact.join(
                segment[field]
                    .as_str()
                    .ok_or("missing recording debug file")?,
            ))
        };
        let debug = fs::read_to_string(path("debug")?).map_err(io_error)?;
        for function in debug.split("\nfunc ").skip(1) {
            let mut lines = function.lines();
            let Some((head, _)) = lines.next().and_then(|line| line.split_once(" frame ")) else {
                continue;
            };
            let Some((_, address_and_source)) = head.split_once(' ') else {
                continue;
            };
            let Some((address, source)) = address_and_source.split_once(' ') else {
                continue;
            };
            if source.rsplit(['/', '\\']).next() != Some("play_input.rs")
                || !lines.any(|line| line.trim_start().starts_with("r4 serial u16 "))
            {
                continue;
            }
            if !debug
                .lines()
                .any(|line| line.trim() == "buttons 0 Buf<u16, 10>")
            {
                return Err("unsupported Tank Racer Controls layout".into());
            }
            let pc = |address: &str| {
                usize::from_str_radix(address.trim_start_matches("0x"), 16)
                    .map_err(|err| format!("invalid Tank Racer sampler address: {err}"))
            };
            let (first, end) = address.split_once("..").ok_or("missing sampler PC range")?;
            let (first, end) = (pc(first)?, pc(end)?);
            let code = fs::read(path("code")?).map_err(io_error)?;
            let base = segment["code_base_words"]
                .as_u64()
                .ok_or("missing code base")? as usize;
            let cseg = segment["cseg"].as_u64().ok_or("missing CSEG")? as u16;
            let mut returns = Vec::new();
            for pc in first..end {
                let offset = pc
                    .checked_sub(base)
                    .ok_or("sampler is outside its code segment")?
                    * 2;
                if code
                    .get(offset..offset + 2)
                    .ok_or("truncated sampler code")?
                    == [0x0e, 0xbe]
                {
                    returns.push(pc as u16);
                }
            }
            if returns.is_empty() || result.is_some() {
                return Err("missing or ambiguous Tank Racer input sampler returns".into());
            }
            result = Some((cseg, first as u16, returns));
        }
    }
    result.ok_or_else(|| "could not find the live Tank Racer input sampler".into())
}
