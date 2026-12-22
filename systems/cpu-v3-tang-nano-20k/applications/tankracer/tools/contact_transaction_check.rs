//! Failure boundaries of in-place contact updates, including external effect writes.
use super::*;

fn load(memory: &mut [u16], at: usize, path: &Path) -> Result<(), Box<dyn Error>> {
    let bytes = fs::read(path)?;
    assert_eq!(bytes.len() % 2, 0);
    for (i, pair) in bytes.chunks_exact(2).enumerate() {
        memory[at + i] = u16::from_le_bytes([pair[0], pair[1]]);
    }
    Ok(())
}

pub fn run(output: &Path, fixture: &Path) -> Result<Value, Box<dyn Error>> {
    let bytes = fs::read(fixture.join("cells.bin"))?.len();
    let source = r#"
fn ptr(a:u16)->Array<u16>{unsafe{Ptr::from_addr(a).as_u16_array()}}
fn at(a:Array<u16>,n:u16)->Array<u16>{unsafe{a.as_ptr().add(n as i16).as_u16_array()}}
fn copy(mut a:Array<u16>,b:Array<u16>,n:u16){let mut i=0u16;while i<n{a[i]=b[i];i+=1;}}
fn main(){
 let data=ptr(0x2000);let c=ptr(0x1000);
 let config=driving::Config{shared_load:false,spring:c,drive:at(c,52),attitude:at(c,572),pose:at(c,577),sampling:at(c,595),environment:at(c,625),auxiliary:at(c,661),body:at(c,673),sine:unsafe{Ptr::from_addr(0).as_i16_array()},angle:unsafe{Ptr::from_addr(0).as_i16_array()}};
 let mut car=driving::bind_core(data,unsafe{Ptr::from_addr(0).as_i16_array()},ptr(0),0);
 car.entity=integer::from_i16(1);car.player=true;car.ready=true;
 let raw=unsafe{view_of(&mut car.ground).as_ptr().as_u16_array()};copy(raw,at(data,266),206);
 copy(car.articulation.as_array(),at(data,472),8);car.turret_z=attitude::get(data,270);
 attitude::put(car.ground.effect.as_array(),0,integer::from_i16(1));
 attitude::put(car.ground.effect.as_array(),2,integer::from_i16(1));
 car.ground.auxiliary[0u16].cached=fix32::zero();car.ground.auxiliary[1u16].cached=fix32::zero();
 attitude::put(car.tracks,10,attitude::get(car.tracks,10)+integer::from_i16(5000));
 attitude::put(at(car.tracks,24),10,attitude::get(at(car.tracks,24),10)+integer::from_i16(5000));

 let mut world=ground::World::begin(static_assets::AssetBytes{first_sector:8192,sector_count:@SECTORS@,byte_len_lo:@LOW@,byte_len_hi:@HIGH@},fix32::from_words(1234,5678),ptr(0x2600));
 world.shield_page=137;world.shield=ptr(0xc000);
 let before=ptr(0x3000);copy(before,raw,206);copy(at(before,206),car.suspension,88);attitude::put(before,147,world.seed);
 let records:Buf<deformation::Record,1>=Buf::new([deformation::record_zero()]);
 let mut surface=deformation::disabled(c,records.as_array());
 let status=driving::contact_and_power(&mut car,&config,&mut world,ptr(0x2400),ptr(0x2500),&mut surface);
 let after=ptr(0x3200);copy(after,raw,206);copy(at(after,206),car.suspension,88);attitude::put(after,147,world.seed);
 unsafe{Ptr::from_addr(0xfe).write(0,status);}halt(0x600d);
}
"#.replace("@SECTORS@", &(bytes/128).to_string())
        .replace("@LOW@", &(bytes&65535).to_string()).replace("@HIGH@", &(bytes>>16).to_string());
    let code = compile("contact-transaction", &source, output)?;
    let mut reports = Vec::new();
    for variant in 0..3 {
        let mut cpu = CpuV3Sim::default();
        cpu.set_boot_window(&code.words);
        let memory = cpu.physical_memory_mut();
        load(memory, 8192 * 64, &fixture.join("cells.bin"))?;
        load(memory, 0x1000, &fixture.join("config.bin"))?;
        load(memory, 0x2000, &fixture.join("recording-initial-0.bin"))?;
        // Only the independent car input is needed; other canonical rows are not installed here.
        let frame = fs::read(fixture.join("frames-0.bin"))?;
        for (i, pair) in frame[..120].chunks_exact(2).enumerate() {
            memory[0x2400 + i] = u16::from_le_bytes([pair[0], pair[1]]);
        }
        load(memory, 0x2600, &fixture.join("directory.bin"))?;
        memory[137 * 16384..138 * 16384].fill(0x79ab);
        // Zero force gains ensure the auxiliary branch is exercised after primary sampling.
        memory[0x1004..0x100c].fill(0);
        if variant == 0 {
            memory[0x2600..0x2640].fill(65535);
        }
        if variant == 1 {
            memory[0x2404] = 2;
            memory[0x2405] = 0;
        }
        if variant == 2 {
            // Move only the auxiliary query into an adjacent nonresident cell.
            let cells = &memory[8192 * 64..];
            let origin = [i32_at(cells, 4), i32_at(cells, 6)];
            let shifts = [cells[8] & 255, cells[8] >> 8];
            let track = &memory[0x2000 + 218..];
            let mut chosen = None;
            let base_x = ((i32_at(track, 18) >> 3) - origin[0]) >> shifts[0];
            let base_z = ((i32_at(track, 22) >> 3) - origin[1]) >> shifts[1];
            for local in [8000i32, 16000, 32000, 64000] {
                let x =
                    (i32_at(track, 0).wrapping_mul(local) >> 12).wrapping_add(i32_at(track, 18));
                let z =
                    (i32_at(track, 4).wrapping_mul(local) >> 12).wrapping_add(i32_at(track, 22));
                let cx = ((x >> 3) - origin[0]) >> shifts[0];
                let cz = ((z >> 3) - origin[1]) >> shifts[1];
                if (0..8).contains(&cx)
                    && (0..8).contains(&cz)
                    && (cx + cz * 8) != base_x + base_z * 8
                    && memory[0x2600 + (cx + cz * 8) as usize] != 65535
                {
                    chosen = Some((local, (cx + cz * 8) as usize));
                    break;
                }
            }
            let (local, cell) = chosen.ok_or("no auxiliary test cell")?;
            memory[0x1000 + 661..0x1000 + 667].fill(0);
            memory[0x1000 + 661..0x1000 + 663].copy_from_slice(&words(local));
            memory[0x2600 + cell] = 65535;
        }
        let mut done = false;
        for _ in 0..2_000_000 {
            if let StepOutcome::Halted { signal } = cpu.step().map_err(|e| format!("{e:?}"))? {
                assert_eq!(signal, PASS);
                done = true;
                break;
            }
        }
        assert!(done, "transaction instruction bound");
        let memory = cpu.physical_memory_slice();
        let status = memory[0xfe];
        assert_eq!(
            status,
            if variant == 1 { 6 } else { 4 },
            "failure stage {variant}"
        );
        assert_eq!(
            &memory[0x3000..0x3128],
            &memory[0x3200..0x3328],
            "variant {variant}: sampling, springs and RNG must roll back"
        );
        for i in 0..16384 {
            let expected = if variant == 2 && (178..180).contains(&i) {
                0
            } else {
                0x79ab
            };
            assert_eq!(
                memory[137 * 16384 + i],
                expected,
                "external effect variant {variant} word {i}"
            );
        }
        reports.push(json!({"variant":variant,"status":status}));
    }
    Ok(json!({"cases":reports,"restored_words":296,"maximum_integer_error":0}))
}

fn i32_at(memory: &[u16], at: usize) -> i32 {
    (u32::from(memory[at]) | u32::from(memory[at + 1]) << 16) as i32
}
