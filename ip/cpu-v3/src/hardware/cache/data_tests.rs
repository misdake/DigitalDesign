use super::*;
use digital_design_circuit::{build_circuit, Circuit};
use digital_design_hardware::VerilogProject;

#[derive(Clone, Copy)]
enum Transfer {
    Read { base: usize, beat: usize },
    Write { base: usize, beat: usize },
    Response,
}

struct Harness {
    circuit: Circuit,
    input: CpuV3DataCacheInput,
    output: CpuV3DataCacheOutput,
    memory: Vec<u16>,
    transfer: Option<Transfer>,
    reserved: Option<Transfer>,
    cycles: usize,
    writes: usize,
    reads: usize,
    stalled: bool,
    trace: Vec<(CpuV3DataCacheInputValue, CpuV3DataCacheOutputValue)>,
}

fn idle() -> CpuV3DataCacheInputValue {
    CpuV3DataCacheInputValue {
        memory_write_data_ready: false,
        reset: false,
        clean_all: false,
        invalidate_all: false,
        line_copy_start: false,
        line_copy_source: 0,
        line_clean_start: false,
        line_clean_address: 0,
        cpu_request_valid: false,
        cpu_write: false,
        cpu_address: 0,
        cpu_write_data: 0,
        cpu_response_ready: true,
        memory_request_ready: true,
        memory_response_valid: false,
        memory_read_data: 0,
        memory_error: false,
    }
}

impl Harness {
    fn new(stalled: bool) -> Self {
        let (circuit, (input, output)) = build_circuit(|| {
            let input = CpuV3DataCacheInput::allocate();
            let output = CpuV3DataCache::emu(&input);
            (input, output)
        });
        let mut h = Self {
            circuit,
            input,
            output,
            memory: (0..262144)
                .map(|word| 0x8a31 ^ (word as u16).wrapping_mul(73) ^ (word >> 4) as u16)
                .collect(),
            transfer: None,
            reserved: None,
            cycles: 0,
            writes: 0,
            reads: 0,
            stalled,
            trace: Vec::new(),
        };
        let mut input = idle();
        input.reset = true;
        h.step(input);
        for _ in 0..66 {
            h.step(idle());
        }
        h
    }

    fn step(&mut self, mut input: CpuV3DataCacheInputValue) -> CpuV3DataCacheOutputValue {
        assert!(self.cycles < 200000, "cache harness cycle limit");
        input.memory_request_ready =
            self.reserved.is_none() && (!self.stalled || self.cycles % 7 >= 3);
        match self.transfer {
            Some(Transfer::Read { base, beat }) => {
                input.memory_response_valid = true;
                input.memory_read_data = (0..4)
                    .map(|lane| u64::from(self.memory[base + 4 * beat + lane]) << (16 * lane))
                    .fold(0, |a, b| a | b);
            }
            Some(Transfer::Write { .. }) => {
                input.memory_write_data_ready = !self.stalled || self.cycles % 5 == 4;
            }
            Some(Transfer::Response) => input.memory_response_valid = true,
            None => {}
        }
        self.input.drive(&mut self.circuit, &input);
        self.circuit.execute_gates();
        let out = self.output.sample(&self.circuit);
        assert!(!out.valid_sweep || !out.cpu_request_ready);
        self.trace.push((input.clone(), out.clone()));
        match self.transfer {
            Some(Transfer::Read { base, beat }) if out.memory_response_ready => {
                self.transfer = (beat != 3).then_some(Transfer::Read {
                    base,
                    beat: beat + 1,
                });
            }
            Some(Transfer::Write { base, beat }) if input.memory_write_data_ready => {
                for lane in 0..4 {
                    self.memory[base + 4 * beat + lane] =
                        (out.memory_write_data >> (16 * lane)) as u16;
                }
                self.transfer = Some(if beat == 3 {
                    Transfer::Response
                } else {
                    Transfer::Write {
                        base,
                        beat: beat + 1,
                    }
                });
            }
            Some(Transfer::Response) if out.memory_response_ready => self.transfer = None,
            _ => {}
        }
        if out.memory_request_valid && input.memory_request_ready {
            let base = out.memory_address as usize;
            let transfer = if out.memory_write {
                self.writes += 1;
                Transfer::Write { base, beat: 0 }
            } else {
                self.reads += 1;
                Transfer::Read { base, beat: 0 }
            };
            if self.transfer.is_none() {
                self.transfer = Some(transfer);
            } else {
                assert!(self.reserved.is_none());
                self.reserved = Some(transfer);
            }
        }
        if self.transfer.is_none() {
            self.transfer = self.reserved.take();
        }
        self.circuit.clock_tick();
        self.cycles += 1;
        out
    }

    fn access(&mut self, write: bool, address: u32, value: u16) -> u16 {
        let mut pending = true;
        for _ in 0..500 {
            let mut input = idle();
            input.cpu_request_valid = pending;
            input.cpu_write = write;
            input.cpu_address = u64::from(address);
            input.cpu_write_data = u64::from(value);
            let out = self.step(input);
            if pending && out.cpu_request_ready {
                pending = false;
            }
            if out.cpu_response_valid {
                assert!(!out.cpu_error);
                // A response can precede line installation. These helpers
                // issue single-pulse maintenance commands immediately after access.
                while self.transfer.is_some() {
                    let drain = self.step(idle());
                    assert!(!drain.cpu_response_valid);
                }
                return out.cpu_read_data as u16;
            }
        }
        panic!("cache access timeout");
    }

    fn clean(&mut self) -> usize {
        let start = self.cycles;
        let mut input = idle();
        input.clean_all = true;
        let out = self.step(input);
        if out.maintenance_done {
            return self.cycles - start;
        }
        for _ in 0..10000 {
            let out = self.step(idle());
            if out.maintenance_done {
                assert!(!out.maintenance_error);
                return self.cycles - start;
            }
        }
        panic!("full clean timeout");
    }
}

fn density_scenario(h: &mut Harness, density: usize, layout: usize) -> usize {
    let mut golden = h.memory[..2096].to_vec();
    for line in 0..128 {
        assert_eq!(h.access(false, (line * 16) as u32, 0), golden[line * 16]);
    }
    for n in 0..density {
        let line = match layout {
            0 => n,
            1 => 127 - n,
            _ => n * 128 / density,
        };
        for word in 0..16 {
            let address = line * 16 + word;
            let value = 0x52ac ^ (address as u16).wrapping_mul(97);
            golden[address] = value;
            h.access(true, address as u32, value);
        }
    }
    let writes = h.writes;
    let cycles = h.clean();
    assert_eq!(h.writes - writes, density);
    assert_eq!(
        &h.memory[..2096],
        golden.as_slice(),
        "full payload and guards"
    );
    assert!(h.clean() <= 3, "sticky hint must skip repeated empty clean");
    assert_eq!(h.writes - writes, density);
    let reads = h.reads;
    for line in 0..128 {
        assert_eq!(h.access(false, (line * 16) as u32, 0), golden[line * 16]);
    }
    assert_eq!(h.reads, reads, "clean retains all resident lines");
    cycles
}

#[test]
fn metadata_cycle_model_cleans_every_density_and_layout() {
    for stalled in [false, true] {
        for layout in 0..3 {
            for density in [0, 1, 8, 32, 64, 128] {
                let mut h = Harness::new(stalled);
                let cycles = density_scenario(&mut h, density, layout);
                println!("CACHE_CLEAN density={density} layout={layout} stalled={stalled} cycles={cycles}");
            }
        }
    }
}

#[test]
fn held_cpu_request_waits_for_metadata_scrub_acceptance() {
    let mut h = Harness::new(false);
    let mut input = idle();
    input.reset = true;
    h.step(input);
    let reads = h.reads;
    let mut accepted = false;
    let mut replied = false;
    for _ in 0..100 {
        let mut input = idle();
        input.cpu_request_valid = !accepted;
        input.cpu_write = true;
        input.cpu_address = 0x20;
        input.cpu_write_data = 0x6a5c;
        let out = h.step(input);
        if out.valid_sweep {
            assert!(!out.cpu_request_ready && !out.cpu_response_valid);
            assert!(!out.memory_request_valid);
        }
        if !accepted && out.cpu_request_ready {
            accepted = true;
        }
        if out.cpu_response_valid {
            assert!(accepted && !out.cpu_error);
            replied = true;
            break;
        }
    }
    assert!(accepted && replied);
    assert_eq!(h.reads - reads, 1);
    assert_eq!(h.access(false, 0x20, 0), 0x6a5c);
}

fn trace_tb(trace: &[(CpuV3DataCacheInputValue, CpuV3DataCacheOutputValue)]) -> String {
    use std::fmt::Write;
    let mut tb = String::from("module tb;reg clk=0;always #5 clk=~clk;\n");
    for value in CpuV3DataCacheInput::verilog_values(&idle()) {
        writeln!(tb, "reg [{}:0] {};", value.width - 1, value.name).unwrap();
    }
    for value in CpuV3DataCacheOutput::verilog_values(&trace[0].1) {
        writeln!(tb, "wire [{}:0] {};", value.width - 1, value.name).unwrap();
    }
    writeln!(
        tb,
        "{} dut(.*);initial begin",
        CpuV3DataCache::verilog_identity().module_name()
    )
    .unwrap();
    for (cycle, (input, output)) in trace.iter().enumerate() {
        for value in CpuV3DataCacheInput::verilog_values(input) {
            writeln!(tb, "{}={}'h{:x};", value.name, value.width, value.value).unwrap();
        }
        tb.push_str("#1;\n");
        for value in CpuV3DataCacheOutput::verilog_values(output) {
            let check = match value.name {
                "cpu_read_data" => output.cpu_response_valid,
                "memory_address" | "memory_write" | "memory_line" => output.memory_request_valid,
                // A descriptor transfers only its address. In particular,
                // lookahead may expose the next address while native Q still
                // holds an older beat. Payload matters on data acceptance.
                "memory_write_data" => input.memory_write_data_ready,
                _ => true,
            };
            if check {
                writeln!(tb, "if({} !== {}'h{:x}) $fatal(1,\"cycle={cycle} {} expected=%h actual=%h\", {}'h{:x}, {});",
                    value.name, value.width, value.value, value.name, value.width, value.value, value.name).unwrap();
            }
        }
        tb.push_str("@(posedge clk);@(negedge clk);\n");
    }
    writeln!(tb, "$display(\"DIGITAL_DESIGN_PASS\");$finish;end\ninitial begin #{};$fatal(1,\"cycle replay timeout\");end\nendmodule", (trace.len()+10)*10).unwrap();
    tb
}

#[test]
#[ignore = "lookup bypass and backpressure replay under portable and official DPB models"]
fn hit_response_is_immediate_and_survives_backpressure() {
    let mut h = Harness::new(true);
    // The lookup itself can acknowledge a hit. A stalled reader must
    // instead see the same value held until handshake, with no new request.
    let expected = h.access(false, 0x21, 0);
    for write in [false, true] {
        let mut input = idle();
        input.cpu_request_valid = true;
        input.cpu_address = 0x21;
        input.cpu_write = write;
        input.cpu_write_data = 0x7654;
        assert!(h.step(input).cpu_request_ready);
        for ready in [false, false, true] {
            let mut input = idle();
            input.cpu_response_ready = ready;
            let out = h.step(input);
            assert!(out.cpu_response_valid && !out.cpu_error && !out.cpu_request_ready);
            if !write {
                assert_eq!(out.cpu_read_data, u64::from(expected));
            }
        }
    }
    assert_eq!(h.access(false, 0x21, 0), 0x7654);
    let tb = trace_tb(&h.trace);
    for vendor in [false, true] {
        run_rtl_golden(&tb, vendor);
    }
}

#[test]
#[ignore = "independent cache cycle model replay under portable and official DPB models"]
fn metadata_cycle_model_matches_rtl() {
    let mut h = Harness::new(true);
    density_scenario(&mut h, 128, 0);
    // Additional sparse holes after a clean must be found by the synchronous
    // pipeline, and a held request must not enter during the final scrub edge.
    h.access(true, 0x21, 0x7654);
    h.access(true, 0x7f1, 0x8abc);
    h.clean();
    let mut input = idle();
    input.reset = true;
    h.step(input);
    let mut accepted = false;
    for _ in 0..100 {
        let mut input = idle();
        input.cpu_request_valid = !accepted;
        input.cpu_address = 0x20;
        let output = h.step(input);
        if output.cpu_request_ready {
            accepted = true;
        }
        if output.cpu_response_valid {
            break;
        }
    }
    assert!(accepted);
    let tb = trace_tb(&h.trace);
    for vendor in [false, true] {
        run_rtl_golden(&tb, vendor);
    }
}

#[test]
#[ignore = "ordered maintenance error with an accepted successor; portable and vendor DPB replay"]
fn full_maintenance_error_keeps_reserved_owner_until_reset() {
    let mut h = Harness::new(true);
    h.access(true, 0x20, 0x7654);
    h.access(true, 0x420, 0x8abc);
    let writes = h.writes;
    let mut command = idle();
    command.clean_all = true;
    h.step(command);
    let mut injected = false;
    for _ in 0..500 {
        let mut input = idle();
        if h.writes == writes + 2 && matches!(h.transfer, Some(Transfer::Response)) {
            input.memory_error = true;
            injected = true;
        }
        h.step(input);
        if injected {
            break;
        }
    }
    assert!(injected, "both descriptors accepted before the error");
    // Freeze the external service after its fault; accepted transactions are
    // deliberately not retracted or reported successful by this test.
    for cycle in 0..32 {
        let value = idle();
        h.input.drive(&mut h.circuit, &value);
        h.circuit.execute_gates();
        let out = h.output.sample(&h.circuit);
        assert!(!out.cpu_request_ready && !out.maintenance_ready && !out.memory_request_valid);
        assert!(out.maintenance_busy && out.maintenance_error);
        assert_eq!(out.maintenance_done, cycle == 0);
        h.trace.push((value, out));
        h.circuit.clock_tick();
    }
    let tb = trace_tb(&h.trace);
    for vendor in [false, true] {
        run_rtl_golden(&tb, vendor);
    }
}

fn run_rtl_golden(tb: &str, vendor: bool) {
    static NEXT_DIRECTORY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let sequence = NEXT_DIRECTORY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!(
        "dcache-lifecycle-{}-{}-{}",
        std::process::id(),
        vendor,
        sequence
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let project = VerilogProject::generate::<CpuV3DataCache>().unwrap();
    let mut sources: Vec<String> = project.files.into_values().collect();
    if vendor {
        let data = CpuV3DualPortCacheData::<ZeroBsramImage>::verilog_source().unwrap();
        let header = data.split("reg [15:0] bank_0_memory").next().unwrap();
        let replacement = format!(
            "{header}{}",
            include_str!("cpu_v3_data_cache_vendor_data_body.vh")
        );
        let name = CpuV3DualPortCacheData::<ZeroBsramImage>::verilog_identity().module_name();
        let source = sources
            .iter_mut()
            .find(|s| s.contains(&format!("module {name}(")))
            .unwrap();
        *source = replacement;
    }
    std::fs::write(directory.join("modules.v"), sources.join("\n")).unwrap();
    std::fs::write(directory.join("tb.v"), tb).unwrap();
    let exe = std::env::var_os("IVERILOG_EXE").unwrap_or_else(|| "iverilog".into());
    let mut compile = std::process::Command::new(exe);
    compile
        .current_dir(&directory)
        .args(["-g2012", "-D__ICARUS__", "-s", "tb", "-o", "sim.vvp"]);
    if vendor {
        compile.arg("-DCPU_V3_CACHE_METADATA_VENDOR").arg(
            std::path::PathBuf::from(std::env::var_os("GOWIN_HOME").unwrap())
                .join("IDE/simlib/gw2a/prim_sim.v"),
        );
    }
    compile.args(["modules.v", "tb.v"]);
    let compile = compile.output().unwrap();
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let exe = std::env::var_os("VVP_EXE").unwrap_or_else(|| "vvp".into());
    let run = std::process::Command::new(exe)
        .current_dir(&directory)
        .arg("sim.vvp")
        .output()
        .unwrap();
    assert!(
        run.status.success()
            && String::from_utf8_lossy(&run.stdout).contains("DIGITAL_DESIGN_PASS"),
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    for line in String::from_utf8_lossy(&run.stdout)
        .lines()
        .filter(|line| line.starts_with("RESIDENT_COPY"))
    {
        println!("{line}");
    }
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
#[ignore = "full-memory density and partial-error goldens under portable and official DPB models"]
fn verify_data_cache_lifecycle_goldens() {
    for vendor in [false, true] {
        for tb in [
            include_str!("cpu_v3_data_cache_lifecycle_tb.v"),
            include_str!("cpu_v3_data_cache_error_prefix_tb.v"),
        ] {
            run_rtl_golden(tb, vendor);
        }
    }
}

#[test]
#[ignore = "critical word return and late-fault stop under portable and official DPB models"]
fn verify_data_cache_response_slot_goldens() {
    let (mut circuit, (input, output)) = build_circuit(|| {
        let input = CpuV3DataCacheInput::allocate();
        let output = CpuV3DataCache::emu(&input);
        (input, output)
    });
    let mut trace = Vec::new();
    let mut step = |value: CpuV3DataCacheInputValue| {
        assert!(trace.len() < 30000, "response-slot model cycle limit");
        input.drive(&mut circuit, &value);
        circuit.execute_gates();
        let out = output.sample(&circuit);
        trace.push((value, out.clone()));
        circuit.clock_tick();
        out
    };
    let mut reset = idle();
    reset.reset = true;
    step(reset.clone());
    let mut scenario = 0;
    for failed_beat in [None, Some(0), Some(1), Some(2), Some(3)] {
        // Include a write to the last word: its acknowledgement depends on
        // descriptor success, not the arrival of the word being replaced.
        let reads = (0..16).map(|word| (false, word));
        for (write, requested_word) in reads.chain([(true, 15)]) {
            let response_beat = if write { 0 } else { requested_word / 4 };
            let mut ready = false;
            for _ in 0..100 {
                if step(idle()).cpu_request_ready {
                    ready = true;
                    break;
                }
            }
            assert!(ready, "response-slot scrub timeout");
            scenario += 1;
            let line_address = 0x1000 + scenario * 16;
            let address = line_address + requested_word;
            let pattern = |word: u64| (0x5371 ^ word ^ ((word & 127) << 9)) as u16;
            let expected = if write { 0 } else { pattern(address) };
            let mut request = idle();
            request.cpu_request_valid = true;
            request.cpu_write = write;
            request.cpu_write_data = 0x651d;
            request.cpu_address = address;
            request.cpu_response_ready = false;
            assert!(step(request).cpu_request_ready);
            let mut request_seen = false;
            for _ in 0..20 {
                let mut wait = idle();
                wait.cpu_response_ready = false;
                let out = step(wait);
                if out.memory_request_valid {
                    assert!(!out.memory_write);
                    assert_eq!(out.memory_address, line_address);
                    request_seen = true;
                    break;
                }
            }
            assert!(request_seen, "response-slot memory request timeout");
            let mut captured = false;
            for beat in 0..4 {
                for _ in 0..beat + 1 {
                    let mut gap = idle();
                    gap.cpu_response_ready = false;
                    let out = step(gap);
                    assert_eq!(out.cpu_response_valid, captured);
                    if captured {
                        assert_eq!(out.cpu_read_data, u64::from(expected));
                    }
                }
                let mut receive = idle();
                receive.cpu_response_ready = false;
                receive.memory_response_valid = true;
                receive.memory_error = failed_beat == Some(beat);
                receive.memory_read_data = (0..4)
                    .map(|lane| u64::from(pattern(line_address + beat * 4 + lane)) << (16 * lane))
                    .fold(0, |a, b| a | b);
                assert!(step(receive).memory_response_ready);
                captured |= response_beat == beat;
                if failed_beat == Some(beat) {
                    break;
                }
            }
            let late = failed_beat.is_some_and(|beat| beat > response_beat);
            let rejected = failed_beat.is_some() && !late;
            for _ in 0..6 {
                let mut hold = idle();
                hold.cpu_response_ready = false;
                hold.cpu_request_valid = true;
                hold.cpu_address = address + 16;
                let out = step(hold);
                assert!(out.cpu_response_valid && !out.cpu_request_ready);
                assert_eq!(out.cpu_error, rejected);
                assert_eq!(
                    out.cpu_read_data,
                    if rejected { 0 } else { u64::from(expected) }
                );
            }
            step(idle());
            if late {
                let stopped = step(idle());
                assert!(!stopped.cpu_request_ready && !stopped.cpu_response_valid);
                step(reset.clone());
            }
        }
    }
    let replay = trace_tb(&trace);
    for vendor in [false, true] {
        run_rtl_golden(&replay, vendor);
        run_rtl_golden(include_str!("cpu_v3_data_cache_response_slot_tb.v"), vendor);
    }
}

#[test]
#[ignore = "requires Icarus and Gowin native RAM models"]
fn verify_dual_address_copy_native_ram() {
    run_rtl_golden(include_str!("cpu_v3_data_cache_tb.v"), true);
}

#[test]
#[ignore = "bounded dual-address copy cycle replay under portable and native RAM models"]
fn dual_address_copy_cycle_model_matches_rtl() {
    let mut h = Harness::new(true);
    h.access(true, 0x120, 0xabcd);
    h.access(true, 0x520, 0xdead);
    let mut source_value = 0xabcd;
    for (src, dst) in [
        (0x120, 0x520),
        (0x120, 0x920),
        (0x120, 0x240),
        (0x2c0, 0x43f0),
        (0x120, 0x120),
    ] {
        if dst == 0x240 {
            source_value = 0xbacc;
            h.access(true, 0x120, source_value);
        }
        let mut input = idle();
        input.line_copy_start = true;
        input.line_copy_source = src;
        input.line_clean_address = dst;
        let out = h.step(input);
        assert!(out.line_copy_ready);
        let mut done = out.maintenance_done;
        for _ in 0..500 {
            if done {
                break;
            }
            let out = h.step(idle());
            assert!(!out.maintenance_error);
            done = out.maintenance_done;
        }
        assert!(done, "dual-address copy model timeout");
        h.step(idle());
        let expected = if src == 0x2c0 {
            h.memory[src as usize]
        } else {
            source_value
        };
        assert_eq!(h.access(false, dst as u32, 0), expected);
    }
    h.clean();
    assert_eq!(h.memory[0x120], source_value);
    assert_eq!(h.memory[0x920], 0xabcd);
    let tb = trace_tb(&h.trace);
    for vendor in [false, true] {
        run_rtl_golden(&tb, vendor);
    }
}
