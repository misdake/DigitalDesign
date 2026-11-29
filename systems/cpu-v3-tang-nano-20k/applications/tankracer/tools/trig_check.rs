//! Complete immutable tables through standard placement, boot packing and scoped word reads.
use super::*;
use cpu_v3_tang_nano_20k::boot;
use rcc::frontend::static_assets::AssetBank;

pub(super) fn angle_bounds(output: &Path) -> Result<Value, Box<dyn Error>> {
    let code = compile(
        "angle-bounds",
        r#"fn main() {
    let table = unsafe { Ptr::from_addr(0x2000).as_i16_array() };
    let rows = unsafe { Ptr::from_addr(0x2200).as_u16_array() };
    let count = unsafe { Ptr::from_addr(0x1ffe).read(0) };
    let mut i = 0u16;
    while i < count {
        let row = i * 6;
        let actual = attitude::angle(table, fix32::load_words(rows, row), fix32::load_words(rows, row + 2));
        if actual != fix32::load_words(rows, row + 4) {
            halt(0x7d02);
        }
        i += 1;
    }
    halt(0x600d);
}"#,
        output,
    )?;
    let edges = [
        i32::MIN,
        -i32::MAX,
        -65537,
        -65536,
        -65535,
        -257,
        -256,
        -255,
        -2,
        -1,
        0,
        1,
        2,
        255,
        256,
        257,
        65535,
        65536,
        65537,
        i32::MAX,
    ];
    let mut cases: Vec<_> = edges
        .into_iter()
        .flat_map(|a| edges.map(|b| (a, b)))
        .collect();
    let mut seed = 0x97c3_145b;
    for _ in 0..2048 {
        let a = random(&mut seed);
        let b = random(&mut seed);
        cases.extend([(a, b), (a >> 16, b >> 16), (a, a.saturating_add(1))]);
    }
    let mut steps = 0;
    for batch in cases.chunks(1024) {
        let mut input = vec![0u16; 512];
        for i in 0..257 {
            input[i] = (i * 31) as u16;
        }
        for &(num, den) in batch {
            let expected = if num == i32::MIN || den == i32::MIN {
                -1
            } else {
                let a = i64::from(num).abs();
                let b = i64::from(den).abs();
                let magnitude = if a == 0 {
                    0
                } else if b == 0 {
                    16384
                } else if a == b {
                    8192
                } else {
                    let lower = a.min(b);
                    let upper = a.max(b);
                    let index = if upper < 65536 {
                        lower * 256 / upper
                    } else {
                        lower / (upper >> 8)
                    };
                    assert!(index <= 256);
                    if a > b {
                        16384 - 31 * index
                    } else {
                        31 * index
                    }
                };
                match (num < 0, den < 0) {
                    (false, false) => magnitude as i32,
                    (true, false) => -magnitude as i32,
                    (false, true) => (32768 - magnitude) as i32,
                    (true, true) => (magnitude - 32768) as i32,
                }
            };
            input.extend(words(num));
            input.extend(words(den));
            input.extend(words(expected));
        }
        steps += sim(&code, &input, batch.len() as u16, 0x600d);
    }
    Ok(json!({"cases":cases.len(),"instruction_steps":steps,"maximum_integer_error":0}))
}

fn compile_asset(
    label: &str,
    body: &str,
    out: &Path,
    producer: &Path,
    start: usize,
) -> Result<(CpuV3Program, Vec<u16>, Value), Box<dyn Error>> {
    let folder = out.join(label);
    fs::create_dir_all(&folder)?;
    let producer = producer.canonicalize()?;
    let sine = producer
        .join("sine.i16.bin")
        .to_string_lossy()
        .replace('\\', "/");
    let angle = producer
        .join("angle.i16.bin")
        .to_string_lossy()
        .replace('\\', "/");
    let roots = format!(
        "mod static_assets;use static_assets::*;\n#[asset] static SINE_BYTES:AssetBytes=AssetBytes::new(include_bytes!(\"{sine}\"));\n#[asset] static ANGLE_BYTES:AssetBytes=AssetBytes::new(include_bytes!(\"{angle}\"));\n"
    );
    let preamble = if label == "vehicle" {
        PREAMBLE
    } else {
        "use crate::dsl_rt::*; mod integer; mod trig_lookup;\n"
    };
    let source = format!("{preamble}{roots}{body}");
    fs::write(folder.join("input.rs"), &source)?;
    let mut options = CompilerOptions::for_separate_code_and_data_segments(0);
    options.asset_banks = vec![AssetBank {
        bytes: start..start + 0x20000,
    }];
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("rcc");
    let mut ir = rcc::frontend::compile_program_named_with_libraries_checked(
        label,
        &source,
        &options,
        &[],
        &RustcCheck::new(folder.join("rustc")),
        &mut |name| {
            let name = name.rsplit('/').next().unwrap();
            let local = match name {
                "integer" => Some(INTEGER),
                "attitude" => Some(ATTITUDE),
                "suspension" => Some(SUSPENSION),
                "drive" => Some(DRIVE),
                "vehicle" => Some(VEHICLE),
                "trig_lookup" => Some(TRIG_ASSET_LOOKUP),
                _ => None,
            };
            if let Some(source) = local {
                return Ok(rcc::frontend::ModuleSource {
                    namespace: rcc::frontend::ModuleNamespace::Scoped,
                    source: source.to_owned(),
                    origin: None,
                });
            }
            if ["static_assets", "gpu_window", "gpu_layout"].contains(&name) {
                let origin = sdk
                    .join(format!("{name}.rs"))
                    .canonicalize()
                    .map_err(|e| e.to_string())?;
                let source = fs::read_to_string(&origin).map_err(|e| e.to_string())?;
                return Ok(rcc::frontend::ModuleSource {
                    namespace: rcc::frontend::ModuleNamespace::Flat,
                    source,
                    origin: Some(origin),
                });
            }
            Err(format!("unexpected asset module {name}"))
        },
    )?;
    assert_eq!(ir.assets.placed.len(), 2);
    let mut memory = vec![0u16; 0x100000];
    let mut resources = Vec::new();
    let mut placed = Vec::new();
    for asset in &ir.assets.placed {
        let load = asset.load_data();
        for (i, pair) in load.chunks_exact(2).enumerate() {
            memory[asset.address / 2 + i] = u16::from_le_bytes([pair[0], pair[1]]);
        }
        resources.push(boot::BootResource::copy(asset.address, load));
        placed.push(json!({"name":asset.name,"address_bytes":asset.address,"payload_bytes":asset.data.len(),"allocated_bytes":asset.load_data().len(),"first_page":asset.address/32768,"last_page":(asset.address+asset.data.len()-1)/32768}));
    }
    let static_words = ir.debug.static_data_end;
    let mut static_data = vec![0u8; static_words * 2];
    for (at, value) in ir.take_static_initializers() {
        memory[at as usize] = value;
        static_data[at as usize * 2..at as usize * 2 + 2].copy_from_slice(&value.to_le_bytes());
    }
    let code = rcc_backend::try_compile(ir, &options, "main")?;
    fs::write(folder.join("program.asm"), &code.listing)?;
    let binary: Vec<u8> = code.words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let package =
        boot::pack_application_with_data(&binary, static_words, &static_data, &resources)?;
    fs::write(folder.join("application.boot.bin"), package)?;
    fs::write(folder.join("application.static-data"), static_data)?;
    Ok((
        code,
        memory,
        json!({"placed":placed,"static_words":static_words,"code_bytes":binary.len()}),
    ))
}
fn prepare(memory: &mut [u16], case: &Value, previous: &Value, frame: &Value) {
    for (name, address) in [
        ("attitude", 0x1100),
        ("suspension", 0x1180),
        ("drive", 0x1300),
        ("motion", 0x1380),
        ("boost", 0x1400),
    ] {
        write_i32(memory, address, &previous[name]);
    }
    for (name, address) in [
        ("suspension_config", 0x1500),
        ("drive_config", 0x1600),
        ("pose_config", 0x1920),
    ] {
        write_i32(memory, address, &case[name]);
    }
    for (i, v) in case["attitude_config"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        memory[0x1900 + i] = v.as_u64().unwrap() as u16;
    }
    feed_vehicle(memory, &frame["input"]);
}
pub(super) fn tables(output: &Path, producer: &Path) -> Result<Value, Box<dyn Error>> {
    let sine = fs::read(producer.join("sine.i16.bin"))?;
    let angle = fs::read(producer.join("angle.i16.bin"))?;
    let mut all_reports = Vec::new();
    for (label, start) in [("aligned", 0x100000), ("page-tail", 0x107f80)] {
        let (code, mut memory, placement) = compile_asset(
            label,
            r#"
fn check(actual:Array<i16>,expected:Array<i16>,count:u16){let saved=read_dseg_page(3);let mut i=0u16;while i<count{if trig_lookup::index(actual,i)!=integer::from_i16(expected[i]){halt(1);}if read_dseg_page(3)!=saved{halt(2);}i+=1;}}
fn main(){unsafe{write_dseg_page(3,Ptr::from_addr(0x1fff).read(0));}let sine=unsafe{addr_of(&SINE_BYTES).as_i16_array()};let angle=unsafe{addr_of(&ANGLE_BYTES).as_i16_array()};check(sine,unsafe{Ptr::from_addr(0x3000).as_i16_array()},20480);check(angle,unsafe{Ptr::from_addr(0x8000).as_i16_array()},257);halt(0x600d);}
"#,
            output,
            producer,
            start,
        )?;
        for (bytes, address) in [(&sine, 0x3000), (&angle, 0x8000)] {
            for (i, pair) in bytes.chunks_exact(2).enumerate() {
                memory[address + i] = u16::from_le_bytes([pair[0], pair[1]]);
            }
        }
        for initial_page in [3, 32] {
            let mut cpu = CpuV3Sim::with_physical_memory_words(memory.len());
            cpu.physical_memory_mut().copy_from_slice(&memory);
            cpu.physical_memory_mut()[0x1fff] = initial_page;
            cpu.set_boot_window(&code.words);
            let mut transitions = 0u64;
            let mut last_page = 3;
            let mut halted = false;
            let mut used = 0;
            for steps in 1..=50_000_000u64 {
                let outcome = cpu.step().expect("trig asset instruction");
                let page = cpu.data_segments()[3];
                if page != last_page {
                    transitions += 1;
                    last_page = page;
                }
                if let StepOutcome::Halted { signal } = outcome {
                    assert_eq!(signal, PASS);
                    assert_eq!(cpu.data_segments(), [0, 1, 2, initial_page]);
                    halted = true;
                    used = steps;
                    break;
                }
            }
            assert!(halted);
            all_reports.push(json!({"placement":label,"initial_dseg3":initial_page,"sine_entries_checked":20480,"angle_entries_checked":257,"sim_instructions":used,"dseg3_transitions":transitions,"placement_metadata":placement,"maximum_integer_error":0,"mapping_restored_after_every_read":true}));
        }
    }
    let (bounds_code, bounds_memory, _) = compile_asset(
        "bounds",
        r#"
fn main(){let which=unsafe{Ptr::from_addr(0x1ffe).read(0)};let mut root=unsafe{addr_of(&SINE_BYTES).as_u16_array()};if which==0{trig_lookup::index(unsafe{addr_of(&SINE_BYTES).as_i16_array()},20480);}else if which==1{trig_lookup::index(unsafe{addr_of(&ANGLE_BYTES).as_i16_array()},257);}else if which==2{root[0u16]=65535;trig_lookup::index(unsafe{addr_of(&SINE_BYTES).as_i16_array()},64);}else{root[3u16]=1;trig_lookup::index(unsafe{addr_of(&SINE_BYTES).as_i16_array()},0);}halt(0x600d);}
"#,
        output,
        producer,
        0x107f80,
    )?;
    for which in 0..4u16 {
        let mut cpu = CpuV3Sim::with_physical_memory_words(bounds_memory.len());
        cpu.physical_memory_mut().copy_from_slice(&bounds_memory);
        cpu.physical_memory_mut()[COUNT] = which;
        cpu.set_boot_window(&bounds_code.words);
        let mut halted = false;
        for _ in 0..10000 {
            if let StepOutcome::Halted { signal } = cpu.step().expect("bounds instruction") {
                assert_eq!(signal, if which == 2 { 0x7d02 } else { 0x7d01 });
                assert_eq!(cpu.data_segments(), [0, 1, 2, 3]);
                halted = true;
                break;
            }
        }
        assert!(halted);
    }
    Ok(
        json!({"all_entries":all_reports,"range_rejections":2,"sector_overflow_rejections":1,
        "oversized_root_rejections":1,"maximum_integer_error":0,
        "scope":"Complete raw i16 tables at aligned/page-tail placements and two incoming mappings; instruction simulation, bounded loops."}),
    )
}
pub(super) fn run(output: &Path, producer: &Path) -> Result<Value, Box<dyn Error>> {
    let report = tables(output, producer)?;
    let all_reports = &report["all_entries"];
    let base = producer.parent().ok_or("producer parent missing")?;
    let vehicle_fixture = base.parent().unwrap().join("vehicle-node/fixtures-final");
    let fixture: Value = serde_json::from_slice(&fs::read(vehicle_fixture.join("vehicle.json"))?)?;
    let qualified = base
        .parent()
        .unwrap()
        .join("vehicle-node/check-final/vehicle/input.rs");
    let source = fs::read_to_string(qualified)?;
    let body = &source[source.find("fn main()").ok_or("vehicle main missing")?..];
    let body = body
        .replace("Ptr::from_addr(0x3000)", "addr_of(&SINE_BYTES)")
        .replace("Ptr::from_addr(0x8000)", "addr_of(&ANGLE_BYTES)");
    let (code, memory, placement) = compile_asset("vehicle", &body, output, producer, 0x100000)?;
    let mut short = Vec::new();
    for case in fixture["cases"].as_array().unwrap().iter().take(4) {
        let frames = case["frames"].as_array().unwrap();
        let count = 10usize;
        let mut m = memory.clone();
        prepare(&mut m, case, &case["initial"], &frames[0]);
        m[COUNT] = count as u16;
        let mut cpu = CpuV3Sim::with_physical_memory_words(m.len());
        cpu.physical_memory_mut().copy_from_slice(&m);
        cpu.set_boot_window(&code.words);
        let mut done = 0;
        let mut used = 0;
        let mut halted = false;
        for steps in 1..=10_000_000u64 {
            let outcome = cpu.step().expect("trig asset instruction");
            if cpu.physical_memory_mut()[0x1009] as usize > done {
                super::vehicle_core_check::check_final(
                    cpu.physical_memory_mut(),
                    &frames[done]["state"],
                );
                done += 1;
                assert_eq!(cpu.data_segments(), [0, 1, 2, 3]);
                if done < count {
                    feed_vehicle(cpu.physical_memory_mut(), &frames[done]["input"]);
                }
            }
            if let StepOutcome::Halted { signal } = outcome {
                assert_eq!(signal, PASS);
                assert_eq!(done, count);
                used = steps;
                halted = true;
                break;
            }
        }
        assert!(halted);
        short.push(json!({"case":case["name"],"updates":done,"checked_i32_values_per_update":109,"sim_instructions":used,"maximum_integer_error":0,"rng":"unchanged frozen-query boundary"}));
    }
    let mut core_reports = Vec::new();
    for (label, name, index) in [
        ("ordinary-orthogonal", "launch-mixed", 8usize),
        ("normalize-polar", "launch-mixed", 9),
        ("airborne-boost", "airborne-boost", 2),
    ] {
        let case = fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap();
        let frames = case["frames"].as_array().unwrap();
        let mut m = memory.clone();
        prepare(&mut m, case, &frames[index - 1]["state"], &frames[index]);
        m[COUNT] = 1;
        let mut result = super::vehicle_core_check::run_core(&code, m, &frames[index]);
        result["label"] = json!(label);
        core_reports.push(result);
    }
    Ok(
        json!({"producer_manifest":producer.join("trig-assets.json").to_string_lossy(),"all_entries":all_reports,"out_of_range_rejections":2,"vehicle_short":short,"vehicle_placement":placement,"vehicle_core":core_reports,"interface":"trig_lookup::index(table,index)->raw fix32; backend selected at compile-time; local backend views i16 values, asset backend resolves a low-memory AssetBytes root to one exact DSEG3 word","scope":"complete physical short replay; immutable DSEG3 read/save/restore and 54MHz direct-core one-cycle peer; excludes native cache/SDRAM/render timing"}),
    )
}
