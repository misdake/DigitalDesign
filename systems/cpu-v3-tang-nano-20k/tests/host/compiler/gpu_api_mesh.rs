//! Directory-only fixtures: metadata/payload bytes are not rendered by this test.
use cpu_v3::{rcc_backend, CpuV3Sim, RunOutcome};
use rcc::frontend::rustc_check::RustcCheck;
use std::path::Path;

const SOURCE: &str = r#"mod gpu_mesh;
static MODEL:Buf<u16,48>=Buf::new([0;48]);static STEP:u16=0;static MESH:Buf<u16,16>=Buf::new([0;16]);
static SUB:Buf<u16,16>=Buf::new([0;16]);static ROW:Buf<u16,64>=Buf::new([0;64]);
fn check(ok:bool){if !ok{halt(0xd000+STEP);}unsafe{addr_of(&STEP).write(0,STEP+1);}}
fn main(){gpu_record_init();let saved=read_dseg_page(3);
 let memory:GpuMemory=GpuMemory{first_sector:0xa000,sector_count:512};
 let desc:MeshDesc=MeshDesc{directory_sector:0xa0ff,directory_word:63,meshlet_count:9,storage:memory};
 let mut i:u16=0;while i<9{ROW[i*2]=0xa010+i*4;ROW[i*2+1]=i%3+1;i+=1;}
 check(gpu_window_write_words(0xa0ff,63,ROW.as_array(),18));check(gpu_mesh_init(MESH.as_array(),desc));
 let mut native=gpu_native_scratch();native[31u16]=1;MODEL[44u16]=1;native[1u16]=199;native[3u16]=16384;
 native[5u16]=57344;native[6u16]=60621;native[7u16]=8192;native[8u16]=128;native[9u16]=128;native[10u16]=33;
 native[32u16]=9;native[65u16]=1;native[75u16]=1;native[85u16]=1;native[89u16]=1;native[97u16]=1;
 native[105u16]=1;native[107u16]=1;native[108u16]=65535;native[109u16]=65535;
 let mut case:u16=0;while case<10{
 check(gpu_record_configure(0,0x9800+case*8,8,0x9a00+case*16,16));
 check(gpu_packet_begin(0,0x8000,0x9000,0,0,0));
 let mut first:u16=0;let mut count:u16=9;
 let shape=case%5;
 if shape==0{count=1;}if shape==1{first=3;count=2;}if shape==2{count=8;}if shape==4{first=9;count=0;}
 if case<5{
 check(gpu_mesh_subset(SUB.as_array(),MESH.as_array(),first,count));
 check(gpu_mesh_draw(0,SUB.as_array(),MODEL.as_array(),native));gpu_mesh_release_directory(SUB.as_array());
 }else{check(gpu_mesh_draw_range(0,MESH.as_array(),MODEL.as_array(),native,first,count));}
 check(gpu_record_close_pass(0));check(gpu_record_seal(0));case+=1;
 }
 // A bad refresh preserves the previous owned snapshot and all CB bytes.
 ROW[17u16]=0;check(gpu_window_write_words(0xa0ff,63,ROW.as_array(),18));
 check(gpu_record_configure(0,0x9900,8,0x9b00,16));check(gpu_packet_begin(0,0x8000,0x9000,0,0,0));
 check(!gpu_mesh_refresh_directory(MESH.as_array()));
 let cached=unsafe{Ptr::from_addr(MESH[GPU_MESH_DIRECTORY_CACHE]).as_u16_array()};check(cached[16u16]==4&&cached[17u16]==0x2a03);
 ROW[17u16]=2;check(gpu_window_write_words(0xa0ff,63,ROW.as_array(),18));check(gpu_mesh_refresh_directory(MESH.as_array()));
 let refreshed=unsafe{Ptr::from_addr(MESH[GPU_MESH_DIRECTORY_CACHE]).as_u16_array()};check(refreshed[16u16]==2&&refreshed[17u16]==0x2a03);let mut c=gpu_record_data(0);
 check(c[GPU_RECORD_COMMAND_USED]==10&&c[GPU_RECORD_PUSH_USED]==16&&c[GPU_RECORD_VALID]==0);
 check(gpu_window_read_words(0x9900,10,ROW.as_array(),1));check(ROW[0u16]==0);
 check(gpu_window_read_words(0x9b00,32,ROW.as_array(),1));check(ROW[0u16]==0);
 // Complete-draw capacity is rejected before even a valid first binding can commit.
 check(gpu_record_configure(0,0x9910,1,0x9b10,16));check(gpu_packet_begin(0,0x8000,0x9000,0,0,0));
 check(!gpu_mesh_draw(0,MESH.as_array(),MODEL.as_array(),native));check(c[GPU_RECORD_COMMAND_USED]==10&&c[GPU_RECORD_PUSH_USED]==16);
 // An active unlit template reuses its World across a multi-meshlet draw.
 check(gpu_record_configure(0,0x9920,1,0x9b20,16));check(gpu_packet_begin(0,0x8000,0x9000,0,0,0));
 native[GPU_SCRATCH_WORLD_MODE]=1|GPU_BIND_TEMPLATE_MODE;
 check(gpu_mesh_draw_range(0,MESH.as_array(),MODEL.as_array(),native,0,1));
 check(c[GPU_RECORD_VALID]&GPU_BIND_TEMPLATE_READY==GPU_BIND_TEMPLATE_READY);
 let cmd=c[GPU_RECORD_COMMAND_USED];let push=c[GPU_RECORD_PUSH_USED];
 check(gpu_mesh_draw_range(0,MESH.as_array(),MODEL.as_array(),native,0,2));
 check(c[GPU_RECORD_COMMAND_USED]==cmd+12&&c[GPU_RECORD_PUSH_USED]==push);
 // A rejected large draw does not reserve its new World or command bytes.
 MODEL[GPU_MODEL_REVISION]+=1;GPU_NATIVE_TEMPLATE_READY[0u16]=1;
 check(!gpu_mesh_draw(0,MESH.as_array(),MODEL.as_array(),native));
 check(c[GPU_RECORD_COMMAND_USED]==cmd+12&&c[GPU_RECORD_PUSH_USED]==push);
 // One native draw and the closing fence fit exactly in a sector.
 check(gpu_record_configure(0,0x9930,1,0x9b30,16));check(gpu_packet_begin(0,0x8000,0x9000,0,0,0));
 check(gpu_mesh_draw_range(0,MESH.as_array(),MODEL.as_array(),native,0,1));
 let push_at_limit=c[GPU_RECORD_PUSH_USED];
 c[GPU_RECORD_COMMAND_USED]=52;
 check(gpu_mesh_draw_range(0,MESH.as_array(),MODEL.as_array(),native,0,1));
 check(c[GPU_RECORD_COMMAND_USED]==58&&c[GPU_RECORD_PUSH_USED]==push_at_limit);
 c[GPU_RECORD_COMMAND_USED]=54;
 check(!gpu_mesh_draw_range(0,MESH.as_array(),MODEL.as_array(),native,0,1));
 check(c[GPU_RECORD_COMMAND_USED]==54&&c[GPU_RECORD_PUSH_USED]==push_at_limit);
 // An empty subset at the physical endpoint retains a representable directory pointer.
 let edge:GpuMemory=GpuMemory{first_sector:65535,sector_count:1};
 let empty:MeshDesc=MeshDesc{directory_sector:65535,directory_word:63,meshlet_count:0,storage:edge};
 gpu_mesh_release_directory(MESH.as_array());check(gpu_mesh_init(MESH.as_array(),empty));check(gpu_mesh_subset(SUB.as_array(),MESH.as_array(),0,0));
 check(SUB[GPU_MESH_DIRECTORY]==65535&&SUB[GPU_MESH_COUNT]==0);
 // Single World meshlets use cached stores within a page and the bounded
 // split transport at a page edge. Check all binding prefix lengths.
 let entry:Buf<u16,2>=Buf::new([0x4322u16,0x2a01]);
 let binding:Buf<u16,14>=Buf::new([3u16,0x4000,0x0284,0x1000,1,0x4000,0x00d3,0x6000,0,0,0,0,0,0]);
 let world:Buf<u16,8>=Buf::new([0x0284u16,0x1000,0,0,0,0,0,0]);
 check(gpu_window_write_world_meshlet(0xb000,12,binding.as_array(),0,entry.as_array()));
 check(gpu_window_write_world_meshlet(0xb000,22,world.as_array(),2,entry.as_array()));
 check(gpu_window_write_world_meshlet(0xb0ff,58,binding.as_array(),0,entry.as_array()));
 check(gpu_window_write_world_meshlet(0xb1ff,60,world.as_array(),2,entry.as_array()));
 check(gpu_window_write_world_meshlet(0xb2ff,56,binding.as_array(),8,entry.as_array()));
 check(gpu_window_write_world_meshlet(0xb3ff,62,binding.as_array(),0,entry.as_array()));
 check(read_dseg_page(3)==saved);check(dcache_clean_all()==0);halt(0x600d);}"#;

fn dma(base: u32, word: u32, local: u32, size: u32) -> u32 {
    0x10000000 | (((base * 128 + word * 2) / 32) << 10) | (local << 3) | (size << 1)
}
#[test]
fn mesh_directory_expands_with_pingpong_prefetch_and_whole_draw_preflight() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("rcc");
    let output = std::env::var_os("RCC_RUSTC_TEST_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| root.join("../../../target/graphics-api-g0"));
    for enabled in [false, true] {
        let mut options = rcc_backend::CompilerOptions::for_separate_code_and_data_segments(0);
        options.gpu_debug = enabled;
        let parsed = crate::checked_flat_fixture::compile(
            "mesh-directory",
            SOURCE,
            &options,
            &RustcCheck::new(output.join(format!("mesh-{enabled}"))),
            &mut |name| {
                std::fs::read_to_string(root.join(format!("{name}.rs"))).map_err(|e| e.to_string())
            },
        )
        .unwrap();
        let program = rcc_backend::try_compile(parsed, &options, "main").unwrap();
        let mut cpu = CpuV3Sim::default();
        cpu.set_boot_window(&program.words);
        assert!(matches!(
            cpu.run(1_000_000).unwrap(),
            RunOutcome::Halted { signal: 0x600d, .. }
        ));
        let memory = cpu.physical_memory_mut();
        let tail = [0x4322, 0x2a01, 1, 0x4000, 2, 0x3000];
        let binding = [3, 0x4000, 0x0284, 0x1000, 1, 0x4000, 0x00d3, 0x6000];
        for (sector, start, prefix) in [
            (0xb000, 12, 0),
            (0xb000, 22, 2),
            (0xb0ff, 58, 0),
            (0xb1ff, 60, 2),
            (0xb2ff, 56, 8),
            (0xb3ff, 62, 0),
        ] {
            let at = sector * 64 + start;
            let expected = if prefix == 2 {
                &binding[2..4]
            } else {
                &binding[..prefix]
            };
            assert_eq!(&memory[at..at + prefix], expected);
            assert_eq!(&memory[at + prefix..at + prefix + 6], &tail);
            assert_eq!(memory[at - 1], 0);
            assert_eq!(memory[at + prefix + 6], 0);
        }
        for (case, first, count) in [(0, 0, 1), (1, 3, 2), (2, 0, 8), (3, 0, 9), (4, 9, 0)]
            .into_iter()
            .flat_map(|(case, first, count)| [(case, first, count), (case + 5, first, count)])
        {
            let push = 0x9a00 + case * 16;
            let mut code = vec![
                0x40000003u32,
                0x70000000,
                dma(push, 0, 69, 0),
                0x40000001,
                0xa0000045,
            ];
            if count != 0 {
                code.extend([
                    0x40000003,
                    dma(push, 64, 92, 2),
                    dma(push, 128, 80, 2),
                    0x40000001,
                    0x500000df,
                    0x600000d3,
                ]);
                for i in 0..count {
                    let record = 0xa010 + (first + i) * 4;
                    let payload = (first + i) % 3 + 1;
                    code.push(0x20000000 | (record << 12) | ((payload - 1) << 1) | (i & 1));
                    if i != 0 {
                        code.push(0x30000002 | ((i - 1) & 1));
                    }
                    code.push(0x40000001);
                }
                code.push(0x30000002 | ((count - 1) & 1));
            }
            code.extend([0x40000003, 0x70000000, 0xf0000000]);
            let mut expected = code
                .iter()
                .flat_map(|w| [*w as u16, (*w >> 16) as u16])
                .collect::<Vec<_>>();
            expected.resize(expected.len().div_ceil(64) * 64, 0);
            let base = (0x9800 + case as usize * 8) * 64;
            assert_eq!(
                &memory[base..base + expected.len()],
                expected,
                "case{case}/{enabled}"
            );
        }
    }
}
#[test]
fn billboard_batches_keep_order_and_reject_overflow_without_consuming_a_quad() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("rcc");
    let options = rcc_backend::CompilerOptions::for_separate_code_and_data_segments(0);
    let source = r#"mod billboard;use billboard::*;mod gpu_api;use gpu_api::*;
fn main(){
 let memory=unsafe{GpuMemory::from_sectors(0xa000,32)};
 let template=unsafe{GpuMemory::from_sectors(0xb000,2)};
 let mut writer=unsafe{BillboardWriter::new(memory,template,2)};
 let corners:Buf<BillboardVertex,4>=Buf::new([BillboardVertex{x:-12,y:23,u:456,v:789};4]);
 writer.begin(Vec3::zero(),16);
 if unsafe{writer.append(Vec3::new(fix32::from_int(-1),fix32::zero(),fix32::zero()),corners.as_array())}{halt(10);}
 let mut i=0u16;
 while i<16{if !unsafe{writer.append(Vec3::new(fix32::from_int(i as i16),fix32::zero(),fix32::zero()),corners.as_array())}{halt(11);}i+=1;}
 if unsafe{writer.append(Vec3::zero(),corners.as_array())}{halt(12);}
 if unsafe{writer.finish()}!=0||writer.batch_count()!=1||writer.used_bytes()!=1152{halt(13);}
 writer.begin(Vec3::zero(),6);
 i=0;while i<3{if !unsafe{writer.append(Vec3::new(fix32::from_words(32+i*64,0),fix32::zero(),fix32::zero()),corners.as_array())}{halt(14);}i+=1;}
 if unsafe{writer.finish()}!=1||writer.batch_count()!=2{halt(15);}
 if dcache_clean_all()!=0{halt(16);}halt(0x600d);
}"#;
    let parsed = rcc::frontend::compile_program_named_with_libraries_checked(
        "billboard-batches",
        source,
        &options,
        &[root.join("gpu_api.rs")],
        &RustcCheck::new(root.join("../../../target/billboard-batch/rustc-format")),
        &mut |name| {
            let origin = root.join(format!("{name}.rs"));
            Ok(rcc::frontend::ModuleSource {
                source: std::fs::read_to_string(&origin).map_err(|e| e.to_string())?,
                origin: Some(origin),
                namespace: rcc::frontend::ModuleNamespace::Flat,
            })
        },
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let program = rcc_backend::try_compile(parsed, &options, "main").unwrap();
    let mut cpu = CpuV3Sim::default();
    cpu.set_boot_window(&program.words);
    // Canonical, degenerate but valid unlit quad for dormant directory entries.
    let template = 0xb000 * 64;
    let memory = cpu.physical_memory_mut();
    memory[template] = 4 | (2 << 8);
    memory[template + 1] = 20 | (6 << 8);
    memory[template + 4] = 1;
    let indices = (1u64 << 6) | (2u64 << 12) | (((2u64 << 6) | (3u64 << 12)) << 18);
    for word in 0..4 {
        memory[template + 64 + 24 + word] = (indices >> (word * 16)) as u16;
    }

    assert!(matches!(
        cpu.run(1_000_000).unwrap(),
        RunOutcome::Halted { signal: 0x600d, .. }
    ));
    let memory = cpu.physical_memory_mut();
    let base = 0xa000 * 64;
    assert_eq!(&memory[base..base + 4], &[0xa001, 7, 0xa009, 2]);
    let record = &memory[base + 64..];
    assert_eq!(record[0], 64 | (32 << 8));
    assert_eq!(record[1], 20 | (96 << 8));
    assert_eq!(record[4], 1);
    assert_eq!(record[14], 16);
    for quad in 0..16 {
        for corner in 0..4 {
            let at = 64 + (quad * 4 + corner) * 6;
            assert_eq!(
                &record[at..at + 6],
                &[
                    quad as u16,
                    0,
                    ((-12i16 as u16) & 1023) | (23 << 10),
                    0,
                    456,
                    789
                ]
            );
        }
    }
    let indices = &record[64 + 16 * 24..];
    for triangle in 0..32 {
        let group = indices[(triangle / 3) * 4..(triangle / 3) * 4 + 4]
            .iter()
            .enumerate()
            .fold(0u64, |v, (i, &word)| v | u64::from(word) << (i * 16));
        let packed = (group >> ((triangle % 3) * 18)) & 0x3ffff;
        let a = (triangle / 2) * 4;
        let (b, c) = if triangle % 2 == 0 {
            (a + 1, a + 2)
        } else {
            (a + 2, a + 3)
        };
        assert_eq!(packed, (a | (b << 6) | (c << 12)) as u64);
    }
    let second = &memory[base + 9 * 64..];
    assert_eq!(second[14], 6);
    for (quad, delta) in [0, 2, 2].into_iter().enumerate() {
        assert_eq!(second[64 + quad * 24], delta, "ties-to-even center {quad}");
    }
}
