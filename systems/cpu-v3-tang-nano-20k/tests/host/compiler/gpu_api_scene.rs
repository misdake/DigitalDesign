//! Public resource adapters consume the fixed B production helpers.
use cpu_v3::{rcc_backend, CpuV3Sim, StepOutcome};
pub(super) const SOURCE: &str = r#"mod gpu_api;use gpu_api::*;
fn check(ok:bool){if !ok{halt(0xbad);}}
fn v(x:i16,y:i16,z:i16)->Vec3{Vec3{x:fix32::from_int(x),y:fix32::from_int(y),z:fix32::from_int(z)}}
fn make_camera()->Camera{
 let projection=Projection::from_focal_pixels(fix32::from_int(200),fix32::from_int(100));
 check(projection.focal_pixels()==fix32::from_int(200));
 let mut camera=Camera::new(CameraDesc{eye:v(0,0,0),angles:v(0,0,0),projection:projection});
 camera.set_projection(Projection::from_vertical_fov(fix32::from_int(1),fix32::from_int(100)));
 let projection=Projection::from_horizontal_fov(fix32::from_int(1),fix32::from_int(100));camera.set_projection(projection);
 camera.set_pose(v(0,0,0),v(0,0,0));let view=camera.view();camera.set_view(view);

 camera
}
fn make_model()->Transform{
 let mut model=Transform::new(Pose{position:v(0,0,-3),angles:v(0,0,0),scale:v(1,1,1)});
 model.set_pose(Pose{position:v(0,0,-3),angles:v(0,0,0),scale:v(1,1,1)});let world=model.world();
 let normal:Mat3x3=Mat3x3{row0:v(1,0,0),row1:v(0,1,0),row2:v(0,0,1)};model.set_matrices(world,normal);

 model
}
fn make_material()->Material{
 let shininess=Shininess::nearest(18);check(shininess.exponent()==16);
 let mut material=Material::new(MaterialDesc{uniform_color:Rgba8{r:180,g:120,b:60,a:255},specular:Rgb8{r:255,g:255,b:255},ambient_response:fix32::from_words(32768,0),directional_response:fix32::from_words(32768,0),shininess:shininess,unlit:false});
 material.set_uniform_color(Rgba8{r:255,g:200,b:100,a:255});material.set_specular(Rgb8{r:255,g:255,b:255},shininess);material.set_response(fix32::from_words(32768,0),fix32::from_words(32768,0));material.set_unlit(false);

 material
}
fn make_state()->RenderState{
 let light:Lighting=Lighting{direction:v(0,0,1),ambient:fix32::from_int(1),directional:fix32::from_int(1)};
 let mut state=RenderState::new(RenderStateDesc{depth:DepthFunc::LessEqual,depth_write:true,blend:BlendMode::Replace,filter:TextureFilter::Bilinear,lighting:light});
 state.set_depth(DepthFunc::LessEqual,true);state.set_blend(BlendMode::Replace);state.set_filter(TextureFilter::Bilinear);state.set_lighting(light);

 state
}
fn main(){
 let a:CommandMemory=CommandMemory{commands:unsafe{GpuMemory::from_sectors(0x9800,512)},push:unsafe{GpuMemory::from_sectors(0x9a00,512)}};
 let absent:Option<CommandMemory>=None;let mut gpu=Gpu::init(GpuConfig{object_arena_bytes:8192,command_a:a,command_b:absent});
 let mut cb=gpu.command_buffer();
 let camera=make_camera();
 let model=make_model();
 let material=make_material();
 let state=make_state();
 let texture=Texture::from_native(TextureDesc{
        format: TextureFormat::Rgb565,memory:unsafe{GpuMemory::from_sectors(0xa800,128)},size_log2:6,full_mip:true});
 let texture_view=texture.view();drop(texture);check(texture_view.width()==64&&texture_view.height()==64);
 let color=ColorBuffer::from_memory(unsafe{GpuMemory::from_sectors(0x8000,2048)});
 let depth=DepthBuffer::from_memory(unsafe{GpuMemory::from_sectors(0x9000,2048)});
 let rtt=color.texture_view();check(rtt.width()==400&&rtt.height()==240);
 let mesh=Mesh::from_native(MeshDesc{directory_sector:0xa000,directory_word:0,meshlet_count:1,storage:unsafe{GpuMemory::from_sectors(0xa000,16)}});
 let empty=mesh.subset(0,0);
 let atlas=UiAtlas::from_native(unsafe{GpuMemory::from_sectors(0xb000,6)},3);
 let mut grid=UiGrid::from_memory(unsafe{GpuMemory::from_sectors(0xb100,6)},&atlas);drop(atlas);
 grid.fill(255);grid.write_text(48,14,b"\x01\x02");grid.write_glyph(49,14,0);
 grid.write(CellRect{x:1,y:1,width:3,height:1},b"\0\x01\x02");
 {let mut pass=cb.pass(color.ptr(), depth.ptr(), ColorLoad::load(), DepthLoad::load());
  pass.set_camera(camera.ptr());pass.set_state(state.ptr());
  pass.draw(model.ptr(), mesh.ptr(), material.ptr(), &texture_view);pass.draw_colored(model.ptr(), mesh.ptr(), material.ptr());
  pass.draw_colored(model.ptr(), empty.ptr(), material.ptr());
  pass.draw_ui(grid.ptr(), CellRect{x:1,y:1,width:3,height:1});
 }
 check(cb.command_words()>20&&cb.push_words()>80);
 drop(empty);drop(mesh);drop(grid);drop(camera);drop(model);drop(material);drop(state);drop(color);drop(depth);drop(cb);drop(gpu);halt(0x600d);
}"#;

#[test]
fn public_scene_factories_bind_draw_and_live_ui_record_in_both_profiles() {
    std::fs::create_dir_all(crate::checked_flat_fixture::output_root()).unwrap();
    for (debug, rgba4444, clamp, atlas_grid) in [
        (false, false, false, 0),
        (true, false, false, 0),
        (false, true, false, 0),
        (true, true, false, 0),
        (false, false, true, 0),
        (true, false, true, 0),
        (false, true, true, 0),
        (true, true, true, 0),
        (false, false, true, 1),
        (true, false, true, 1),
        (false, false, true, 2),
        (true, false, true, 2),
        (false, false, true, 3),
        (true, false, true, 3),
    ] {
        let mut source = if rgba4444 {
            SOURCE.replace("TextureFormat::Rgb565", "TextureFormat::Rgba4444")
        } else {
            SOURCE.to_owned()
        };
        if clamp {
            source = source.replace("let texture_view=texture.view();", "let mut texture_view=texture.view();texture_view.set_address_mode(TextureAddressMode::ClampToEdge);");
        }
        if atlas_grid != 0 {
            source=source.replace("texture_view.set_address_mode(TextureAddressMode::ClampToEdge);",
                &format!("texture_view.set_atlas_grid({atlas_grid});texture_view.set_address_mode(TextureAddressMode::Repeat);texture_view.set_address_mode(TextureAddressMode::ClampToEdge);"));
        }
        if atlas_grid == 3 {
            source = source.replace("let state=make_state();", "let mut state=make_state();state.set_lod_bias(fix!(-0.5));state.set_filter(TextureFilter::Trilinear);let state_ptr=state.ptr();state_ptr.set_filter(TextureFilter::Bilinear);state_ptr.set_lod_bias(fix!(-0.5));");
        }
        if !debug {
            source = source
                .replace(
                    "let texture=Texture::from_native(TextureDesc{",
                    "let desc=TextureDesc{",
                )
                .replace(
                    "size_log2:6,full_mip:true});",
                    "size_log2:6,full_mip:true};",
                )
                .replace(
                    "texture.view()",
                    "TextureView::from_native(desc,TextureAddressMode::Repeat)",
                )
                .replace("drop(texture);", "");
        }
        let parsed = super::gpu_api_resources::parse(&source, "public-b-scene", debug)
            .unwrap_or_else(|error| panic!("{error}"));
        let static_words = parsed.debug.static_data_end;
        assert!(static_words <= 8192);
        let global = |name| match parsed
            .debug
            .globals
            .iter()
            .find(|item| item.name == name)
            .unwrap()
            .loc
        {
            rcc::VarLoc::Global(address) => usize::from(address),
            _ => unreachable!(),
        };
        let record = global("GPU_CB_RECORDS");
        let facts = global("GPU_CB_RESOURCE_FACTS");
        let fault = match parsed
            .debug
            .globals
            .iter()
            .find(|item| item.name == "GPU_API_FAULT")
            .unwrap()
            .loc
        {
            rcc::VarLoc::Global(address) => usize::from(address),
            _ => unreachable!(),
        };
        let mut options = rcc_backend::CompilerOptions::for_separate_code_and_data_segments(0);
        options.gpu_debug = debug;
        let program = rcc_backend::try_compile(parsed, &options, "main").unwrap();
        let mut cpu = CpuV3Sim::default();
        cpu.set_boot_window(&program.words);
        cpu.physical_memory_mut()[0xa000 * 64..0xa000 * 64 + 2].copy_from_slice(&[0xa001, 1]);
        let mut halted = false;
        let mut minimum_sp = 0xc000u16;
        for _ in 0..5_000_000 {
            let sp = cpu.registers()[13];
            if sp != 0 {
                minimum_sp = minimum_sp.min(sp);
            }
            if let StepOutcome::Halted { signal } = cpu.step().unwrap() {
                assert_eq!(
                    signal,
                    0x600d,
                    "fault {:?}",
                    &cpu.physical_memory_mut()[fault..fault + 6]
                );
                halted = true;
                break;
            }
        }
        assert!(halted, "bounded public scene adapter timeout");
        let stack_words = usize::from(0xc000 - minimum_sp);
        assert!(
            static_words + stack_words <= 8192,
            "combined static/observed-stack budget"
        );
        let memory = cpu.physical_memory_mut();
        assert_eq!(
            memory[record + 15],
            6,
            "actual Mesh/Texture/Grid/Atlas facts missing or empty draw added a fact"
        );
        let kinds: Vec<_> = memory[facts..facts + 24]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|fact| fact[2])
            .collect();
        assert_eq!(kinds, [5, 6, 1, 2, 4, 3]);
        let output = crate::checked_flat_fixture::output_root().join(format!(
            "public-scene-budget-{debug}-rgba{rgba4444}-clamp{clamp}-grid{atlas_grid}.json"
        ));
        std::fs::write(output,serde_json::to_vec_pretty(&serde_json::json!({"static_bytes":static_words*2,"observed_stack_bytes":stack_words*2,"max_frame_words":program.debug.functions.iter().map(|function|function.frame_size).max().unwrap_or(0),"fact_words":&memory[facts..facts+24],"commands":&memory[0x9800*64..0x9800*64+usize::from(memory[record+5])],"push":&memory[0x9a00*64..0x9a00*64+usize::from(memory[record+6])]})).unwrap()).unwrap();
        let push = &memory[0x9a00 * 64..0x9a00 * 64 + usize::from(memory[record + 6])];
        let header = 0x36
            | if rgba4444 { 0x100 } else { 0 }
            | if clamp { 0x200 } else { 0 }
            | (atlas_grid << 10);
        assert!(
            push.windows(4).any(|w| w == [0xa800, header, 0xffff, 0xff]),
            "native format and mip/filter bits lost during public recording"
        );
        if atlas_grid == 3 {
            assert!(
                push.windows(8).any(|w| w[0] == 0xa800
                    && w[1] == header
                    && w[4] >> 8 == 0xf8
                    && w[6] == 0
                    && w[7] == 0),
                "signed half-level bias must survive owner/ptr filter updates and native recording"
            );
        }
        let grid = &memory[0xb100 * 64..0xb100 * 64 + 375];
        assert_eq!(grid[25], 0x00ff);
        assert_eq!(grid[26], 0x0201);
        assert_eq!(
            grid[374], 0x0001,
            "single glyph preserves its packed neighbour at the last cell"
        );
        assert!(grid[..25].iter().all(|&word| word == 0xffff));
        let commands = &memory[0x9800 * 64..0x9800 * 64 + 128];
        assert_eq!(
            commands
                .as_chunks::<2>()
                .0
                .iter()
                .filter(|words| words[1] >> 12 == 3)
                .count(),
            2
        );
        assert_eq!(
            commands
                .as_chunks::<2>()
                .0
                .iter()
                .filter(|words| words[1] >> 12 == 11)
                .count(),
            1
        );
    }
}

#[test]
fn unlit_bank_reuses_native_instances_and_matches_ordinary_binding_bytes() {
    const BANK_SOURCE: &str = r#"mod gpu_api;use gpu_api::*;
fn main(){
 let memory:CommandMemory=CommandMemory{commands:unsafe{GpuMemory::from_sectors(0x9800,512)},push:unsafe{GpuMemory::from_sectors(0x9a00,512)}};
 let other:CommandMemory=CommandMemory{commands:unsafe{GpuMemory::from_sectors(0xfc00,512)},push:unsafe{GpuMemory::from_sectors(0xfe00,512)}};
 let mut gpu=Gpu::init(GpuConfig{object_arena_bytes:8192,command_a:memory,command_b:Some(other)});
 let mut a=gpu.command_buffer();let mut b=gpu.command_buffer();
 let mut cam=Camera::new(CameraDesc::new(Vec3::zero(),Vec3::zero(),Projection::from_focal_pixels(fix32::from_int(200),fix32::from_int(120))));
 let model=Transform::new(Pose::identity());
 let red=Material::new(MaterialDesc::diffuse(Rgba8{r:220,g:10,b:20,a:255}).with_unlit(true));
 let blue=Material::new(MaterialDesc::diffuse(Rgba8{r:10,g:20,b:220,a:128}).with_unlit(true));
 let state=RenderState::new(RenderStateDesc::opaque(Lighting::ambient(fix32::one())));
 let color=ColorBuffer::from_memory(unsafe{GpuMemory::from_sectors(0x8000,2048)});
 let depth=DepthBuffer::from_memory(unsafe{GpuMemory::from_sectors(0x9000,2048)});
 let mesh=Mesh::from_native(MeshDesc{directory_sector:0xa000,directory_word:0,meshlet_count:1,storage:unsafe{GpuMemory::from_sectors(0xa000,16)}});
 let mut bank=UnlitBank::new(mesh.ptr());
 let r=bank.add_colored(state.ptr(),red.ptr());
 let u=bank.add_colored(state.ptr(),blue.ptr());
 let again=bank.add_colored(state.ptr(),red.ptr());if r!=again{halt(0xbad);}
 a.reset();a.prepare_unlit(&mut bank,cam.ptr(),model.ptr());
 {let mut p=a.pass(color.ptr(),depth.ptr(),ColorLoad::load(),DepthLoad::load());p.set_camera(cam.ptr());p.set_state(state.ptr());
 p.draw_unlit(&bank,r,0,1);p.draw_unlit(&bank,u,0,1);
 let indices:Buf<u16,2>=Buf::new([0,0]);unsafe{p.draw_unlit_indexed(&bank,r,indices.as_array(),2);}}
 cam.set_pose(Vec3::new(fix32::one(),fix32::zero(),fix32::zero()),Vec3::zero());
 a.patch_unlit(&bank,cam.ptr(),color.ptr(),depth.ptr());
 {let mut p=b.pass(color.ptr(),depth.ptr(),ColorLoad::load(),DepthLoad::load());p.set_camera(cam.ptr());p.set_state(state.ptr());
 p.draw_colored(model.ptr(),mesh.ptr(),red.ptr());p.draw_colored(model.ptr(),mesh.ptr(),blue.ptr());
 p.draw_colored(model.ptr(),mesh.ptr(),red.ptr());p.draw_colored(model.ptr(),mesh.ptr(),red.ptr());}
 halt(0x600d);
}"#;
    for (debug, capacity) in [(false, 2), (true, 2), (false, 256)] {
        let source = BANK_SOURCE.replace(
            "UnlitBank::new(mesh.ptr())",
            &format!("UnlitBank::with_capacity(mesh.ptr(), {capacity})"),
        );
        let program = compile_bank_fixture(&source, debug, "unlit-bank-native");
        let records = match program
            .debug
            .globals
            .iter()
            .find(|g| g.name == "GPU_CB_RECORDS")
            .unwrap()
            .loc
        {
            rcc::VarLoc::Global(at) => usize::from(at),
            _ => unreachable!(),
        };
        let mut cpu = CpuV3Sim::default();
        cpu.set_boot_window(&program.words);
        cpu.physical_memory_mut()[0xa000 * 64..0xa000 * 64 + 2].copy_from_slice(&[0xa001, 1]);
        let mut halted = false;
        for _ in 0..5_000_000 {
            if let StepOutcome::Halted { signal } = cpu.step().unwrap() {
                assert_eq!(signal, 0x600d);
                halted = true;
                break;
            }
        }
        assert!(halted, "bounded unlit-bank timeout");
        let memory = cpu.physical_memory_mut();
        let snapshots = |memory: &[u16], records: usize, slot: usize| {
            let c = &memory[records + slot * 160..records + (slot + 1) * 160];
            let commands =
                &memory[usize::from(c[1]) * 64..usize::from(c[1]) * 64 + usize::from(c[5])];
            let mut view = vec![0; 64];
            let mut world = vec![0; 64];
            let mut result = Vec::new();
            for code in commands.as_chunks::<2>().0 {
                let opcode = code[1] >> 12;
                if opcode == 1 {
                    let sector = (usize::from(code[1] & 4095) << 4) | usize::from(code[0] >> 12);
                    let word = usize::from((code[0] >> 6) & 48);
                    let local = (code[0] >> 3) & 127;
                    let source = sector * 64 + word;
                    let target = match local {
                        92 => &mut view,
                        80 => &mut world,
                        _ => continue,
                    };
                    let count = target.len();
                    target.copy_from_slice(&memory[source..source + count]);
                } else if opcode == 3 {
                    result.push((view.clone(), world.clone(), code[0] >> 1));
                }
            }
            result
        };
        assert_eq!(
            snapshots(memory, records, 0),
            snapshots(memory, records, 1),
            "fixed-bank native binding bytes differ"
        );
        assert_eq!(snapshots(memory, records, 0).len(), 4);
        assert_eq!(
            memory[records + 15],
            3,
            "mesh and two target resource facts"
        );
        let baseline = compile_bank_fixture(
            &BANK_SOURCE.replace(
                "cam.set_pose(Vec3::new(fix32::one(),fix32::zero(),fix32::zero()),Vec3::zero());",
                "",
            ),
            debug,
            "unlit-bank-tail-baseline",
        );
        let baseline_records = match baseline
            .debug
            .globals
            .iter()
            .find(|g| g.name == "GPU_CB_RECORDS")
            .unwrap()
            .loc
        {
            rcc::VarLoc::Global(at) => usize::from(at),
            _ => unreachable!(),
        };
        let mut baseline_cpu = CpuV3Sim::default();
        baseline_cpu.set_boot_window(&baseline.words);
        baseline_cpu.physical_memory_mut()[0xa000 * 64..0xa000 * 64 + 2]
            .copy_from_slice(&[0xa001, 1]);
        let mut finished = false;
        for _ in 0..5_000_000 {
            if let StepOutcome::Halted { signal } = baseline_cpu.step().unwrap() {
                assert_eq!(signal, 0x600d);
                finished = true;
                break;
            }
        }
        assert!(finished);
        let expected_prefix =
            snapshots(baseline_cpu.physical_memory_mut(), baseline_records, 1)[..2].to_vec();
        for command in ["p.draw_colored(model.ptr(),mesh.ptr(),blue.ptr());"] {
            let mixed = BANK_SOURCE.replace(
                "p.draw_unlit(&bank,r,0,1);p.draw_unlit(&bank,u,0,1);",
                &format!("p.draw_unlit(&bank,r,0,1);{command}p.draw_unlit(&bank,r,0,1);"),
            );
            let rejected = compile_bank_fixture(&mixed, debug, "unlit-bank-exclusive");
            let mut cpu = CpuV3Sim::default();
            cpu.set_boot_window(&rejected.words);
            cpu.physical_memory_mut()[0xa000 * 64..0xa000 * 64 + 2].copy_from_slice(&[0xa001, 1]);
            let mut stopped = false;
            for _ in 0..5_000_000 {
                if let StepOutcome::Halted { signal } = cpu.step().unwrap() {
                    assert_ne!(signal, 0x600d, "mixed bank command accepted: {command}");
                    stopped = true;
                    break;
                }
            }
            assert!(stopped, "bounded mixed-bank timeout");
            let memory = cpu.physical_memory_mut();
            let used = usize::from(memory[records + 5]);
            let commands = &memory[0x9800 * 64..0x9800 * 64 + used];
            assert_eq!(
                commands
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .filter(|p| p[1] >> 12 == 3)
                    .count(),
                2,
                "generic tail must append, then bank resumption rejects before its draw"
            );
            assert_eq!(
                snapshots(memory, records, 0),
                expected_prefix,
                "generic tail must preserve its native Render/Instance bytes"
            );
        }
        for replacement in [
            "a.reset();",
            "a.reset();a.prepare_unlit(&mut bank,cam.ptr(),model.ptr());a.reset();",
            "a.reset();a.prepare_unlit(&mut bank,cam.ptr(),model.ptr());bank.add_colored(state.ptr(),red.ptr());",
        ] {
            let invalid = BANK_SOURCE.replace(
                "a.reset();a.prepare_unlit(&mut bank,cam.ptr(),model.ptr());",
                replacement,
            );
            let rejected = compile_bank_fixture(&invalid, debug, "unlit-bank-lifecycle");
            let mut cpu = CpuV3Sim::default();
            cpu.set_boot_window(&rejected.words);
            cpu.physical_memory_mut()[0xa000 * 64..0xa000 * 64 + 2].copy_from_slice(&[0xa001, 1]);
            let mut stopped = false;
            for _ in 0..5_000_000 {
                if let StepOutcome::Halted { signal } = cpu.step().unwrap() {
                    assert_ne!(
                        signal, 0x600d,
                        "invalid bank lifecycle accepted: {replacement}"
                    );
                    stopped = true;
                    break;
                }
            }
            assert!(stopped, "bounded rejected-bank timeout");
        }
    }
}

#[test]
fn linked_unlit_draws_preserve_tint_across_asset_pages() {
    const SOURCE: &str = r#"mod gpu_api;use gpu_api::*;
mod static_assets;use static_assets::AssetBytes;
static MATERIALS:Buf<UnlitMaterial,1>=Buf::new([UnlitMaterial::colored()]);
fn mapped_draw(linked:&mut UnlitAssetRecorder,materials:Array<UnlitMaterial>,batch:&UnlitAssetDraws,world:Array<u16>){
    let mut position=unsafe{linked.position_words(world)};
    let mut i=0u16;
    while i<24 {position[i]=world[i];i+=1;}
    unsafe{linked.draw(materials,batch,position);}
}
fn main(){
    let memory=CommandMemory{commands:unsafe{GpuMemory::from_sectors(0x9800,512)},push:unsafe{GpuMemory::from_sectors(0x9a00,512)}};
    let mut gpu=Gpu::init(GpuConfig{object_arena_bytes:8192,command_a:memory,command_b:None});
    let mut commands=gpu.command_buffer();
    let camera=Camera::new(CameraDesc::new(Vec3::zero(),Vec3::zero(),Projection::from_focal_pixels(fix32::from_int(200),fix32::from_int(120))));
    let mut model=Transform::new(Pose::identity());
    let state=RenderState::new(RenderStateDesc::transparent(Lighting::ambient(fix32::one())));
    let color=ColorBuffer::from_memory(unsafe{GpuMemory::from_sectors(0x8000,2048)});
    let depth=DepthBuffer::from_memory(unsafe{GpuMemory::from_sectors(0x9000,2048)});
    let mesh=Mesh::from_native(MeshDesc{directory_sector:0xa000,directory_word:0,meshlet_count:1,storage:unsafe{GpuMemory::from_sectors(0xa000,16)}});
    let asset=AssetBytes{first_sector:0xb0ff,sector_count:2,byte_len_lo:256,byte_len_hi:0};
    let split=AssetBytes{first_sector:0xb1ff,sector_count:2,byte_len_lo:256,byte_len_hi:0};
    let saved=read_dseg_page(3);
    let world:Buf<u16,24>=Buf::new([0,1,0,0,0,0,0,3,0,0,0,1,0,0,0,0,0,0,0,0,0,1,0,0]);
    let mut moved_world=world.as_array();
    let cross=UnlitAssetDraws{asset:split,word:60,count:1,half_color:true};
    let mut table:Buf<UnlitMaterial,1>=Buf::new([UnlitMaterial::colored()]);
    let mut materials=table.as_array();
    let texture=TextureDesc{memory:unsafe{GpuMemory::from_sectors(0xa800,64)},size_log2:6,full_mip:false,format:TextureFormat::Rgba4444};
    {
        let mut pass=commands.pass(color.ptr(),depth.ptr(),ColorLoad::load(),DepthLoad::load());
        pass.set_camera(camera.ptr());
        pass.set_state(state.ptr());
        signal(7,0);
        // Three rows end exactly at the 16-bit aperture address wrap.
        let batch=UnlitAssetDraws{asset,word:49,count:3,half_color:true};
        unsafe{pass.draw_unlit_asset_batch(model.ptr(),mesh.ptr(),MATERIALS.as_array(),&batch);}
        if read_dseg_page(3)!=saved{halt(0x6001);}
        let batch=UnlitAssetDraws{asset:split,word:60,count:3,half_color:true};
        unsafe{pass.draw_unlit_asset_batch_world(model.ptr(),mesh.ptr(),MATERIALS.as_array(),&batch,world.as_array());}
        if read_dseg_page(3)!=saved{halt(0x6002);}
        moved_world[7u16]=5;
        unsafe{pass.draw_unlit_asset_batch_world_from_owners(&mut model,&mesh,MATERIALS.as_array(),&batch,moved_world);}
        if read_dseg_page(3)!=saved{halt(0x6004);}
        moved_world[7u16]=7;
        unsafe{pass.draw_unlit_asset_batch_at_world(&mut model,&mesh,MATERIALS.as_array(),&batch,moved_world);}
        let model_ref=model.ptr();
        let canonical=model_ref.world();
        if canonical.row0.w!=fix!(5){halt(0x6005);}
        // A staged transient position with no draw must not escape its batch.
        let empty=UnlitAssetDraws{asset:split,word:0,count:1,half_color:false};
        moved_world[7u16]=9;
        unsafe{pass.draw_unlit_asset_batch_at_world(&mut model,&mesh,MATERIALS.as_array(),&empty,moved_world);}
        unsafe{pass.draw_unlit_asset_batch(model.ptr(),mesh.ptr(),MATERIALS.as_array(),&batch);}
        if read_dseg_page(3)!=saved{halt(0x6006);}
        let single=UnlitAssetDraws{asset,word:59,count:1,half_color:true};
        let mut instance=0u16;
        signal(7,1);
        while instance<16 {
            moved_world[7u16]=11+instance;
            unsafe{pass.draw_unlit_asset_batch_at_world(&mut model,&mesh,MATERIALS.as_array(),&single,moved_world);}
            if read_dseg_page(3)!=saved{halt(0x6007);}
            instance+=1;
        }
        signal(7,2);
        // The single record crosses the DSEG3 page. Reuse it while changing
        // both its World and the same-address material table.
        moved_world[7u16]=27;
        unsafe{pass.draw_unlit_asset_batch_at_world(&mut model,&mesh,materials,&cross,moved_world);}
        moved_world[7u16]=28;
        unsafe{pass.draw_unlit_asset_batch_at_world(&mut model,&mesh,materials,&cross,moved_world);}
        materials[0u16]=UnlitMaterial::textured(texture,TextureAddressMode::ClampToEdge);
        moved_world[7u16]=29;
        unsafe{pass.draw_unlit_asset_batch_at_world(&mut model,&mesh,materials,&cross,moved_world);}
        moved_world[7u16]=30;
        unsafe{pass.draw_unlit_asset_batch_at_world(&mut model,&mesh,materials,&cross,moved_world);}
        if read_dseg_page(3)!=saved{halt(0x6008);}
    }
    if dcache_clean_all()!=0{halt(0x6003);}
    signal(8,commands.command_words());
    commands.reset();
    signal(7,3); // The harness replaces the row between recordings.
    {
        let mut pass=commands.pass(color.ptr(),depth.ptr(),ColorLoad::load(),DepthLoad::load());
        pass.set_camera(camera.ptr());
        pass.set_state(state.ptr());
        moved_world[7u16]=31;
        unsafe{pass.draw_unlit_asset_batch_at_world(&mut model,&mesh,materials,&cross,moved_world);}
        moved_world[7u16]=32;
        unsafe{pass.draw_unlit_asset_batch_at_world(&mut model,&mesh,materials,&cross,moved_world);}
        if read_dseg_page(3)!=saved{halt(0x6009);}
    }
    if dcache_clean_all()!=0{halt(0x600a);}
    signal(8,commands.command_words());
    commands.reset();
    {
        let mut pass=commands.pass(color.ptr(),depth.ptr(),ColorLoad::load(),DepthLoad::load());
        pass.set_camera(camera.ptr());
        pass.set_state(state.ptr());
        let mut linked=unsafe{pass.linked_unlit_assets(&mut model,&mesh)};
        let edge=UnlitAssetDraws{asset,word:59,count:1,half_color:true};
        moved_world[7u16]=33;
        mapped_draw(&mut linked,materials,&edge,moved_world);
        if read_dseg_page(3)!=0xb0{halt(0x600b);}
        moved_world[7u16]=34;
        mapped_draw(&mut linked,materials,&cross,moved_world);
        if read_dseg_page(3)!=0xb0{halt(0x600c);}
        let next=UnlitAssetDraws{asset:split,word:65,count:1,half_color:true};
        moved_world[7u16]=35;
        mapped_draw(&mut linked,materials,&next,moved_world);
        if read_dseg_page(3)!=0xb2{halt(0x600e);}
        unsafe{write_dseg_page(3,saved);}
    }
    if dcache_clean_all()!=0{halt(0x600f);}
    signal(8,commands.command_words());
    halt(0x600d);
}"#;
    let linked: [u16; 15] = [
        0, 1, 0, 0xccfe, 0xb0f8, 0, 1, 0, 0x0671, 0xa1ee, 0, 1, 0, 0x0671, 0xa1ee,
    ];
    for debug in [false, true] {
        let program = compile_bank_fixture(SOURCE, debug, "linked-unlit-draws");
        let mut cpu = CpuV3Sim::default();
        cpu.set_boot_window(&program.words);
        let memory = cpu.physical_memory_mut();
        memory[0xa000 * 64..0xa000 * 64 + 2].copy_from_slice(&[0xa001, 1]);
        for (sector, word) in [(0xb0ff, 49), (0xb1ff, 60)] {
            let first = sector * 64 + word;
            memory[first..first + linked.len()].copy_from_slice(&linked);
        }
        let mut milestones = [0; 3];
        let mut snapshots = Vec::new();
        let finished = (0..1_000_000).any(|_| match cpu.step().unwrap() {
            StepOutcome::Signaled(event) if event.signal_type == 7 => {
                if event.value == 3 {
                    let address = 0xb1ff * 64 + 60;
                    cpu.physical_memory_mut()[address + 3..address + 5]
                        .copy_from_slice(&[0x1357, 0xcc88]);
                } else {
                    milestones[usize::from(event.value)] = cpu.retired_words();
                }
                false
            }
            StepOutcome::Signaled(event) if event.signal_type == 8 => {
                snapshots.push(linked_unlit_worlds(cpu.physical_memory_mut(), event.value));
                false
            }
            StepOutcome::Halted { signal } => {
                assert_eq!(signal, 0x600d);
                true
            }
            _ => false,
        });
        assert!(
            finished,
            "linked draw recording exceeded its instruction bound"
        );
        println!(
            "linked unlit draws (debug={debug}): mixed {}, single {}, code {} words",
            milestones[1] - milestones[0],
            milestones[2] - milestones[1],
            program.total_code_words(),
        );
        assert_eq!(snapshots.len(), 3);
        let (uploads, first) = &snapshots[0];
        let tints: Vec<_> = first.iter().map(|row| [row[0], row[1]]).collect();
        let translations: Vec<_> = first.iter().map(|row| [row[2], row[3]]).collect();
        let textures: Vec<_> = first.iter().map(|row| row[4]).collect();
        assert_eq!(
            tints,
            [[0x667f, 0xb07c], [0x0338, 0xa177], [0x0338, 0xa177]]
                .repeat(5)
                .into_iter()
                .chain([[0x0338, 0xa177]; 16])
                .chain([[0x667f, 0xb07c]; 4])
                .collect::<Vec<_>>()
        );
        assert_eq!(
            translations,
            [
                [0, 0],
                [0, 0],
                [0, 0],
                [0, 3],
                [0, 3],
                [0, 3],
                [0, 5],
                [0, 5],
                [0, 5],
                [0, 7],
                [0, 7],
                [0, 7],
                [0, 5],
                [0, 5],
                [0, 5]
            ]
            .into_iter()
            .chain((11..31).map(|x| [0, x]))
            .collect::<Vec<_>>()
        );
        assert_eq!(*uploads, 30);
        assert_eq!(textures, [vec![0; 33], vec![0xa800; 2]].concat());
        let (uploads, second) = &snapshots[1];
        assert_eq!(*uploads, 2);
        assert_eq!(
            second,
            &[
                [0x092b, 0xcc44, 0, 31, 0xa800],
                [0x092b, 0xcc44, 0, 32, 0xa800]
            ]
        );
        let (uploads, mapped) = &snapshots[2];
        assert_eq!(*uploads, 3);
        assert_eq!(
            mapped,
            &[
                [0x0338, 0xa177, 0, 33, 0xa800],
                [0x092b, 0xcc44, 0, 34, 0xa800],
                [0x0338, 0xa177, 0, 35, 0xa800]
            ]
        );
        let memory = cpu.physical_memory_mut();
        let first = 0xb0ff * 64 + 49;
        assert_eq!(&memory[first..first + linked.len()], &linked);
        let first = 0xb1ff * 64 + 60;
        let mut replaced = linked;
        replaced[3..5].copy_from_slice(&[0x1357, 0xcc88]);
        assert_eq!(&memory[first..first + linked.len()], &replaced);
    }
}

fn linked_unlit_worlds(memory: &[u16], count: u16) -> (usize, Vec<[u16; 5]>) {
    let mut active_world = None;
    let mut uploads = 0;
    let mut rows = Vec::new();
    let base = 0x9800 * 64;
    for [low, high] in memory[base..base + usize::from(count)].as_chunks::<2>().0 {
        if high >> 12 == 1 && (low >> 3) & 127 == 80 {
            uploads += 1;
            let sector = (usize::from(high & 4095) << 4) | usize::from(low >> 12);
            active_world = Some(&memory[sector * 64..sector * 64 + 64]);
        } else if high >> 12 == 3 {
            let world = active_world.expect("draw must have a World binding");
            assert_eq!(world[56] & 24, 16, "alpha blend with depth write disabled");
            rows.push([world[60], world[61], world[6], world[7], world[52]]);
        }
    }
    (uploads, rows)
}

fn compile_bank_fixture(source: &str, debug: bool, label: &str) -> rcc_backend::CpuV3Program {
    let parsed = super::gpu_api_resources::parse(source, label, debug)
        .unwrap_or_else(|error| panic!("{error}"));
    let mut options = rcc_backend::CompilerOptions::for_separate_code_and_data_segments(0);
    options.gpu_debug = debug;
    rcc_backend::try_compile(parsed, &options, "main").unwrap()
}

#[test]
fn particle_dma_reuses_only_matching_constants_in_one_recording() {
    const SOURCE: &str = r#"mod gpu_api;use gpu_api::*;
static PACKET: Buf<u16, { PARTICLE_TEMPLATE_WORDS as usize }> =
    Buf::new([0; PARTICLE_TEMPLATE_WORDS as usize]);
static PARAMS:Buf<u16,52>=Buf::new([0;52]);
static DATA:Buf<u16,64>=Buf::new([0;64]);
fn main(){
    let memory=CommandMemory::new(unsafe{GpuMemory::from_sectors(0x9800,512)},
                                  unsafe{GpuMemory::from_sectors(0x9a00,512)});
    let mut gpu=Gpu::init(GpuConfig::single(memory));
    let mut commands=gpu.command_buffer();
    let camera=Camera::new(CameraDesc::new(Vec3::zero(),Vec3::zero(),
        Projection::from_focal_pixels(fix32::from_int(200),fix32::from_int(120))));
    let state=RenderState::new(RenderStateDesc::transparent(Lighting::ambient(fix32::one())));
    let color=ColorBuffer::from_memory(unsafe{GpuMemory::from_sectors(0x8000,2048)});
    let depth=DepthBuffer::from_memory(unsafe{GpuMemory::from_sectors(0x9000,2048)});
    let texture=TextureDesc{memory:unsafe{GpuMemory::from_sectors(0xb000,64)},size_log2:6,
        full_mip:false,format:TextureFormat::Rgba4444};
    let material=UnlitMaterial::textured(texture,TextureAddressMode::ClampToEdge);
    let packet=PACKET.as_array();
    let data=DATA.as_array();
    unsafe{init_particle_template(packet,PARAMS.as_array());}
    signal(8,0);
    let mut iteration=0u16;
    while iteration<2 {
        commands.reset();
        {
            let mut pass=commands.pass(color.ptr(),depth.ptr(),ColorLoad::load(),DepthLoad::load());
            pass.set_camera(camera.ptr());
            pass.set_state(state.ptr());
            unsafe {
                pass.draw_particle_quads(&material,packet,data,1,65535);
                pass.draw_particle_quads(&material,packet,data,2,65535);
                pass.draw_particle_quads(&material,packet,data,1,32767);
                pass.draw_particle_quads(&material,packet,data,1,65535);
            }
        }
        signal(8,commands.command_words());
        iteration+=1;
    }
    halt(0x600d);
}"#;
    let program = compile_bank_fixture(SOURCE, false, "particle-uniform-reuse");
    let resident = super::gpu_api_replay::global(&program, "GPU_RESIDENT");
    let mut cpu = CpuV3Sim::default();
    cpu.set_boot_window(&program.words);
    let mut recordings = 0;
    for _ in 0..1_000_000 {
        match cpu.step().unwrap() {
            StepOutcome::Signaled(event) if event.signal_type == 8 => {
                if event.value == 0 {
                    // Only test recording. Model installation of the resident program.
                    cpu.physical_memory_mut()[resident] = 0x100 | (304 >> 1);
                    continue;
                }
                let memory = cpu.physical_memory_slice();
                let base = 0x9800 * 64;
                let code = &memory[base..base + usize::from(event.value)];
                let sources: Vec<_> = code
                    .windows(14)
                    .filter(|p| p[12..] == [0x1b0, 0x3000])
                    .map(|p| (p[2] >> 12) | (p[3] << 4))
                    .collect();
                assert_eq!(sources.len(), 4);
                let first = sources[0];
                // Headers and payloads use two sectors per draw. New constants add one.
                assert_eq!(sources, [first, first, first + 5, first + 8]);
                assert_eq!(memory[usize::from(first) * 64 + 45], 65535);
                assert_eq!(memory[usize::from(first + 5) * 64 + 45], 32767);
                recordings += 1;
            }
            StepOutcome::Halted { signal } => {
                assert_eq!((signal, recordings), (0x600d, 2));
                return;
            }
            _ => {}
        }
    }
    panic!("particle recording did not finish");
}

#[test]
fn packed_meshlet_copies_must_fit_the_registered_storage() {
    const SOURCE: &str = r#"
mod gpu_api;use gpu_api::*;
mod static_assets;use static_assets::AssetBytes;
fn main() {
    let cmd=unsafe{GpuMemory::from_sectors(0x9800,512)};
    let push=unsafe{GpuMemory::from_sectors(0x9a00,512)};
    let gpu=Gpu::init(GpuConfig::single(CommandMemory::new(cmd,push)));
    let storage=unsafe{GpuMemory::from_sectors(0xa000,16)};
    let mut mesh=Mesh::from_native(MeshDesc::from_memory(storage,0,1));
    let asset=AssetBytes{first_sector:0xb000,sector_count:1,byte_len_lo:8,byte_len_hi:0};
    let ranges:Buf<u16,2>=Buf::new([0,1]);
    let runs=MeshSectorRuns{
        memory:unsafe{GpuMemory::from_sectors(0xa010,1)},
        ranges:ranges.as_array(),range_count:1,meshlet_count:1,
    };
    unsafe {
        mesh.pack_meshlet_sectors(asset,&runs);
        mesh.select_meshlet_sectors(&runs,true);
        mesh.select_meshlet_sectors(&runs,false);
    }
    halt(0x600d);
}"#;
    let program = compile_bank_fixture(SOURCE, false, "packed-meshlet-storage");
    for (primary, alternate, expected) in [
        (1, 13, 0x600d),
        (1, 14, 0xe001),
        (16, 13, 0xe001),
        (1, 0x6060, 0xe001),
        (1, 0, 0xe001),
    ] {
        let mut cpu = CpuV3Sim::default();
        cpu.set_boot_window(&program.words);
        let memory = cpu.physical_memory_mut();
        memory[0xa000 * 64..][..2].copy_from_slice(&[0xa001, 2]);
        memory[0xb000 * 64..][..4].copy_from_slice(&[0, primary, alternate, 0]);
        let halted = (0..100_000).find_map(|_| match cpu.step().unwrap() {
            StepOutcome::Halted { signal } => Some(signal),
            _ => None,
        });
        assert_eq!(halted, Some(expected), "sectors {primary} and {alternate}");
    }
}

#[test]
fn linked_unlit_position_runs_match_individual_recording() {
    const SOURCE: &str = r#"mod gpu_api;use gpu_api::*;
mod static_assets;use static_assets::AssetBytes;
fn main(){
    let memory=CommandMemory::new(
        unsafe{GpuMemory::from_sectors(0x9800,COMMAND_SECTORS)},
        unsafe{GpuMemory::from_sectors(0x9a00,PUSH_SECTORS)});
    let mut gpu=Gpu::init(GpuConfig::single(memory));
    let mut commands=gpu.command_buffer();
    let camera=Camera::new(CameraDesc::new(Vec3::zero(),Vec3::zero(),
        Projection::from_focal_pixels(fix32::from_int(200),fix32::from_int(120))));
    let mut model=Transform::new(Pose::identity());
    let state=RenderState::new(RenderStateDesc::transparent(Lighting::ambient(fix32::one())));
    let color=ColorBuffer::from_memory(unsafe{GpuMemory::from_sectors(0x8000,2048)});
    let depth=DepthBuffer::from_memory(unsafe{GpuMemory::from_sectors(0x9000,2048)});
    let mesh=Mesh::from_native(MeshDesc{directory_sector:0xa000,directory_word:0,meshlet_count:1,
        storage:unsafe{GpuMemory::from_sectors(0xa000,16)}});
    // The five-word row straddles a DSEG3 page.
    let asset=AssetBytes{first_sector:0xb1ff,sector_count:2,byte_len_lo:256,byte_len_hi:0};
    let mut batch=UnlitAssetDraws{asset,word:60,count:1,half_color:true};
    let texture=TextureDesc{memory:unsafe{GpuMemory::from_sectors(0xa800,64)},size_log2:6,
        full_mip:false,format:TextureFormat::Rgba4444};
    let table:Buf<UnlitMaterial,1>=Buf::new([UnlitMaterial::colored()]);
    let mut materials=table.as_array();
    let world:Buf<u16,24>=Buf::new([0,1,0,0,0,0,0,5,0,0,0,1,0,0,0,0,0,0,0,0,0,1,0,0]);
    let mut first=world.as_array();
    let poses:Buf<u16,48>=Buf::new([0;48]);
    let mut following=poses.as_array();
    let mut i=0u16;
    while i<24 {
        following[i]=first[i];
        following[i+24]=first[i];
        i+=1;
    }
    following[7u16]=7;
    following[31u16]=11;
    let second=following;
    let third=unsafe{following.as_ptr().add(24).as_u16_array()};
    let none=unsafe{Ptr::from_addr(0).as_u16_array()};
    let saved=read_dseg_page(3);
    {
        let mut pass=commands.pass(color.ptr(),depth.ptr(),ColorLoad::load(),DepthLoad::load());
        pass.set_camera(camera.ptr());
        pass.set_state(state.ptr());
        BODY
        if read_dseg_page(3)!=saved {halt(0x6001);}
        if CHECK_SCOPE {
            // A new material at the same address cannot reuse the previous run's binding.
            materials[0u16]=UnlitMaterial::textured(texture,TextureAddressMode::ClampToEdge);
            batch.half_color=false;
            first[7u16]=13;
            ONE
        }
    }
    if CHECK_SCOPE {
        // Another Pass and a canonical Transform must not inherit a transient World.
        let mut pass=commands.pass(color.ptr(),depth.ptr(),ColorLoad::load(),DepthLoad::load());
        pass.set_camera(camera.ptr());
        pass.set_state(state.ptr());
        unsafe{pass.draw_unlit_asset_batch(model.ptr(),mesh.ptr(),materials,&batch);}
        if read_dseg_page(3)!=saved {halt(0x6002);}
    }
    if dcache_clean_all()!=0 {halt(0x6003);}
    signal(8,commands.command_words());
    halt(0x600d);
}"#;
    const DRAW: &str =
        "unsafe{pass.draw_unlit_asset_batch_at_world(&mut model,&mesh,materials,&batch,POSE);}";
    const RUN: &str =
        "unsafe{pass.draw_unlit_asset_position_run(&mut model,&mesh,materials,&batch,\
        &UnlitPositions{first,following,more:2});}";
    const SINGLE: &str =
        "unsafe{pass.draw_unlit_asset_position_run(&mut model,&mesh,materials,&batch,\
        &UnlitPositions{first,following:none,more:0});}";
    let ordinary = ["first", "second", "third"]
        .map(|pose| DRAW.replace("POSE", pose))
        .join("\n");
    for debug in [false, true] {
        let fixture = |body: &str, one: &str, command: u16, push: u16, check_scope: bool| {
            SOURCE
                .replace("BODY", body)
                .replace("ONE", one)
                .replace("COMMAND_SECTORS", &command.to_string())
                .replace("PUSH_SECTORS", &push.to_string())
                .replace("CHECK_SCOPE", if check_scope { "true" } else { "false" })
        };
        let reference = fixture(&ordinary, &DRAW.replace("POSE", "first"), 8, 16, true);
        let candidate = fixture(RUN, SINGLE, 8, 16, true);
        let (reference, reference_runs) =
            position_run_recording(&reference, debug, "unlit-positions-reference");
        let (observed, observed_runs) =
            position_run_recording(&candidate, debug, "unlit-positions-combined");
        assert_eq!(reference_runs, 0);
        assert_eq!(
            observed_runs, 1,
            "only the three-position call should enter the run encoder"
        );
        assert_eq!(observed, reference);
        assert_eq!(observed.halt, 0x600d);
        assert_eq!(observed.uploads, 5);
        assert_eq!(
            observed
                .rows
                .iter()
                .map(|row| [row[2], row[3]])
                .collect::<Vec<_>>(),
            [[0, 5], [0, 7], [0, 11], [0, 13], [0, 5]],
        );
        assert_eq!(
            observed.rows.iter().map(|row| row[4]).collect::<Vec<_>>(),
            [0, 0, 0, 0xa800, 0xa800],
        );

        let full = fixture(RUN, SINGLE, 8, 16, true);
        let outside_unsafe = full.replace(RUN, &RUN.replace("unsafe{", "{"));
        let error =
            match super::gpu_api_resources::parse(&outside_unsafe, "unlit-positions-unsafe", debug)
            {
                Err(error) => error,
                Ok(_) => panic!("position run compiled outside an unsafe scope"),
            };
        assert!(error.contains("unsafe"), "{error}");

        // Hold command or push capacity at the second position. The batch must
        // fall back and record that position before the ordinary third draw fails.
        for (command, push, label) in [(1, 16, "commands"), (8, 4, "push")] {
            let prefix = if command == 1 {
                "pass.invalidate_textures();".repeat(4)
            } else {
                String::new()
            };
            let baseline = fixture(&format!("{prefix}{ordinary}"), "", command, push, false);
            let linked = fixture(&format!("{prefix}{RUN}"), "", command, push, false);
            let (expected, _) =
                position_run_recording(&baseline, debug, &format!("unlit-positions-{label}-ref"));
            let (observed, attempted) =
                position_run_recording(&linked, debug, &format!("unlit-positions-{label}-run"));
            assert_eq!(
                attempted, 1,
                "the attempted run must take the capacity fallback"
            );
            assert_eq!(observed, expected);
            assert_eq!(
                observed.halt, 0xe001,
                "capacity {label} words {:?} draws {}",
                observed.words, observed.draws
            );
            assert_eq!(observed.words, None);
            assert_eq!(
                observed.draws, 2,
                "capacity fixture must admit exactly two draws"
            );
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct PositionRunRecording {
    halt: u16,
    words: Option<u16>,
    draws: usize,
    commands: Vec<u16>,
    push: Vec<u16>,
    uploads: usize,
    rows: Vec<[u16; 5]>,
}

// Keep the fixed command and push extents so a capacity fault can be compared
// even when it aborts before command_words is reported.
fn position_run_recording(source: &str, debug: bool, label: &str) -> (PositionRunRecording, usize) {
    let program = compile_bank_fixture(source, debug, label);
    let run = program
        .debug
        .functions
        .iter()
        .find(|function| function.name.ends_with("gpu_mesh_draw_position_run"))
        .map(|function| function.addr.0 as u16);
    let mut cpu = CpuV3Sim::default();
    cpu.set_boot_window(&program.words);
    let memory = cpu.physical_memory_mut();
    memory[0xa000 * 64..0xa000 * 64 + 2].copy_from_slice(&[0xa001, 1]);
    let asset = 0xb1ff * 64 + 60;
    memory[asset..asset + 5].copy_from_slice(&[0, 1, 0, 0xccfe, 0xb0f8]);
    let mut commands = None;
    let mut attempts = 0;
    for _ in 0..1_000_000 {
        if run == Some(cpu.pc()) {
            attempts += 1;
        }
        match cpu.step().unwrap() {
            StepOutcome::Signaled(event) if event.signal_type == 8 => commands = Some(event.value),
            StepOutcome::Halted { signal } => {
                let memory = cpu.physical_memory_mut();
                let cb = &memory[0x9800 * 64..0x9800 * 64 + 8 * 64];
                let draws = cb
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .filter(|words| words[1] == 0x3000)
                    .count();
                let (uploads, rows) = commands
                    .map(|words| linked_unlit_worlds(memory, words))
                    .unwrap_or_default();
                let recording = PositionRunRecording {
                    halt: signal,
                    words: commands,
                    draws,
                    commands: cb.to_vec(),
                    push: memory[0x9a00 * 64..0x9a00 * 64 + 16 * 64].to_vec(),
                    uploads,
                    rows,
                };
                return (recording, attempts);
            }
            _ => {}
        }
    }
    panic!("position run recording exceeded its instruction bound");
}
