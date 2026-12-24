//! Execute the actual RCC mixer against an independent bounded page-mailbox peer.
use cpu_v3::{rcc_backend, Device, StepOutcome};
use cpu_v3_tang_nano_20k::{
    system_emu::CpuV3SystemEmu,
    system_sim::{CpuV3SystemSim, VBlankMode},
};
use rcc::frontend::{compile_program_named_checked, rustc_check::RustcCheck};
use std::{any::Any, cell::RefCell, path::Path, process::Command, rc::Rc};

#[derive(Default)]
struct Wire {
    queued: [Option<u16>; 4],
    active: [u16; 4],
    last: [u16; 4],
    writes: [u16; 4],
    gains: [u16; 4],
    steps: [u16; 2],
    packed: bool,
    frame: u16,
    samples: u32,
    hold: bool,
}
impl Wire {
    fn boundary(&mut self) {
        for i in 0..4 {
            if let Some(page) = self.queued[i].take() {
                self.active[i] = page;
            }
        }
    }
    fn status(&self) -> u16 {
        if self.hold {
            return 60;
        }
        (0..4).fold(0, |v, i| {
            v | (u16::from(self.queued[i].is_some()) << (i + 2))
        })
    }
}
struct Peer(Rc<RefCell<Wire>>, bool);
impl Device for Peer {
    fn read(&mut self, _: &mut [u16], channel: u8) -> u16 {
        let mut s = self.0.borrow_mut();
        if self.1 {
            match channel {
                0..=3 => s.last[usize::from(channel)],
                4..=7 => s.writes[usize::from(channel - 4)],
                8 => s.status(),
                9..=12 => s.gains[usize::from(channel - 9)],
                13..=14 => s.steps[usize::from(channel - 13)],
                _ => 0,
            }
        } else if channel == 7 {
            s.status()
        } else if channel == 0 {
            // Advancing Display is external; transition-only stop polls it.
            s.frame = s.frame.wrapping_add(1);
            s.boundary();
            s.frame
        } else {
            0
        }
    }
    fn write(&mut self, _: &mut [u16], channel: u8, value: u16) {
        let mut s = self.0.borrow_mut();
        if self.1 {
            if channel == 0 {
                s.samples += 1600;
                if s.samples >= 4096 {
                    s.samples -= 4096;
                    s.boundary();
                }
            } else if channel == 1 {
                s.boundary();
            } else if channel == 2 {
                s.hold = value != 0;
            }
        } else if channel == 5 {
            match value >> 12 {
                0..=3 => s.gains[usize::from(value >> 12)] = value & 4095,
                slot @ 4..=5 if s.packed => s.steps[usize::from(slot - 4)] = value & 4095,
                _ => panic!("unknown mixer control {value:#x}"),
            }
        } else if channel == 6 {
            let lane = usize::from((value >> 10) & 3);
            assert!(s.queued[lane].is_none(), "write to a full hardware slot");
            let allowed = if s.packed && matches!(lane, 0 | 3) {
                0x1000
            } else {
                0
            };
            assert_eq!(value & 0xf000 & !allowed, 0, "reserved page bits");
            if value & 0x1000 != 0 {
                assert_eq!(value & 7, 0, "unaligned rate table");
            }
            s.last[lane] = value & 0x13ff;
            s.queued[lane] = Some(value & 1023);
            s.writes[lane] += 1;
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn compile(body: &str, baseline: bool) -> rcc_backend::CpuV3Program {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let app = root.join("applications/tankracer");
    let old = baseline.then(|| std::env::var("TANKRACER_AUDIO_BASELINE").unwrap());
    let mixer = std::fs::read_to_string(old.as_ref().map_or_else(
        || app.join("driving/race_audio.rs"),
        |p| Path::new(p).join("driving/race_audio.rs"),
    ))
    .unwrap();
    let packer = old.as_ref().map_or_else(
        || app.join("tools/race_audio.py"),
        |p| Path::new(p).join("tools/race_audio.py"),
    );
    let generator = if body == SHIELD {
        r#"import sys,tempfile
from pathlib import Path
sys.path.insert(0,str(Path(sys.argv[1]).parent))
import race_audio
with tempfile.TemporaryDirectory() as folder:
    code,_=race_audio.bake(Path(folder),True,resources=[])
    print(code.split('#[asset')[0])
    print('pub const RACE_PCM:AssetBytes=AssetBytes{first_sector:32768,sector_count:5120,byte_len_lo:0,byte_len_hi:10};')"#
    } else {
        "import runpy,sys;from pathlib import Path;print(runpy.run_path(sys.argv[1])['bake'](Path('.'),False)[0])"
    };
    let constants = Command::new("python")
        .args(["-B", "-c", generator])
        .env(
            "TANKRACER_RATE_AUDIO",
            if body == SHIELD {
                "engine-sequence"
            } else {
                ""
            },
        )
        .arg(packer)
        .output()
        .unwrap();
    assert!(
        constants.status.success(),
        "{}",
        String::from_utf8_lossy(&constants.stderr)
    );
    let constants = String::from_utf8(constants.stdout)
        .unwrap()
        .replace("first_sector:0", "first_sector:64");
    let body_source = body.replace(
        "// COLLISION_PROBE",
        if baseline {
            ""
        } else {
            "race_audio::collision(aux.as_array());"
        },
    );
    let stubs = if baseline {
        STUBS.replace("mod rate_control;", "")
    } else {
        STUBS.to_owned()
    };
    let source = format!("{stubs}\n{constants}\n{body_source}");
    let options =
        rcc_backend::CompilerOptions::for_separate_code_and_data_segments(if body == BENCH {
            0x8000
        } else {
            0
        });
    let check = std::env::var_os("RCC_RUSTC_TEST_DIR")
        .map_or_else(|| root.join("../../target/audio-unit"), Into::into);
    let ir = compile_program_named_checked(
        "tankracer-audio",
        &source,
        &options,
        &RustcCheck::new(check),
        &mut |name| {
            let name = name.rsplit('/').next().unwrap();
            if name == "race_audio" {
                Ok(format!(
                    "{}\n{}",
                    mixer.replace("#![link_cseg = \"frame\"]", "").replace(
                        "RACE_PAGE_MAP.as_array()[page >> 1]",
                        if body == PROTOCOL {
                            // Identity map for the isolated CPU boot window.
                            "((page | 128) & 65534) | ((page | 129) << 8)"
                        } else {
                            "RACE_PAGE_MAP.as_array()[page >> 1]"
                        }
                    ),
                    if body == PROTOCOL {
                        EXERCISE
                    } else if body == SHIELD {
                        SHIELD_EXERCISE
                    } else {
                        ""
                    }
                ))
            } else if name == "rate_control" {
                std::fs::read_to_string(app.join("driving/rate_control.rs"))
                    .map(|s| s.replace("#![link_cseg = \"frame\"]", ""))
                    .map_err(|e| e.to_string())
            } else if name == "scene_parent" {
                Ok(SCENE.to_owned())
            } else if name == "player_world" {
                Ok(PLAYER.to_owned())
            } else {
                std::fs::read_to_string(if app.join("rcc").join(format!("{name}.rs")).is_file() {
                    app.join("rcc").join(format!("{name}.rs"))
                } else {
                    root.join("rcc").join(format!("{name}.rs"))
                })
                .map_err(|e| e.to_string())
            }
        },
    )
    .unwrap();
    rcc_backend::try_compile(ir, &options, "main").unwrap()
}

#[test]
fn loops_priority_boundaries_and_transitions() {
    run_protocol(PROTOCOL);
}

#[test]
fn shield_uses_continuous_pitch_and_survives_competing_cues() {
    run_protocol(SHIELD);
}

fn run_protocol(body: &str) {
    let code = compile(body, false);
    let wire = Rc::new(RefCell::new(Wire {
        packed: body == SHIELD,
        ..Wire::default()
    }));
    let mut cpu = cpu_v3::CpuV3Sim::default();
    cpu.set_boot_window(&code.words);
    cpu.attach_device(3, Box::new(Peer(wire.clone(), false)));
    cpu.attach_device(7, Box::new(Peer(wire.clone(), true)));
    for _ in 0..2_000_000 {
        if let StepOutcome::Halted { signal } = cpu.step().unwrap() {
            assert_eq!(
                signal,
                0x600d,
                "pc={:#x}, writes={:?}, steps={:?}, last={:?}",
                cpu.pc(),
                wire.borrow().writes,
                wire.borrow().steps,
                wire.borrow().last
            );
            return;
        }
    }
    panic!("audio protocol exceeded instruction bound");
}

#[test]
fn stop_has_a_refresh_bound_when_hardware_never_releases() {
    let code = compile(
        "fn main(){let mut m=race_audio::Mixer::new();dev_send(7,2,1);m.stop();halt(0x600d);}",
        false,
    );
    let wire = Rc::new(RefCell::new(Wire::default()));
    let mut cpu = cpu_v3::CpuV3Sim::default();
    cpu.set_boot_window(&code.words);
    cpu.attach_device(3, Box::new(Peer(wire.clone(), false)));
    cpu.attach_device(7, Box::new(Peer(wire, true)));
    for _ in 0..100_000 {
        if let StepOutcome::Halted { signal } = cpu.step().unwrap() {
            assert_eq!(signal, 0x7fa1);
            return;
        }
    }
    panic!("stop exceeded instruction bound");
}

#[test]
fn native_mixer_trace_runs_without_faults() {
    let baseline = std::env::var_os("TANKRACER_AUDIO_BASELINE").is_some();
    let code = compile(BENCH, baseline);
    let wire = Rc::new(RefCell::new(Wire::default()));
    let mut sim = CpuV3SystemSim::new(VBlankMode::Manual);
    sim.cpu_mut().physical_memory_mut()[0x8000..0x8000 + code.words.len()]
        .copy_from_slice(&code.words);
    sim.cpu_mut().set_pc(0x8000);
    let mut emu = CpuV3SystemEmu::from_instruction_sim(sim).unwrap();
    emu.attach_device(3, Box::new(Peer(wire.clone(), false)));
    emu.attach_device(7, Box::new(Peer(wire, true)));
    let mut begin = None;
    let mut rows = Vec::new();
    let mut complete = false;
    for _ in 0..10_000_000 {
        let mut marker = None;
        let result = emu
            .step_observing(|write, _| {
                if write.device == 7 && write.channel == 11 {
                    marker = Some(write.value);
                }
                true
            })
            .unwrap()
            .unwrap();
        if let Some(marker) = marker {
            if marker == 0 {
                begin = Some(emu.cycles());
            } else {
                rows.push(emu.cycles() - begin.take().unwrap());
            }
        }
        assert!(!result.fault, "native audio fault {}", result.fault_code);
        if result.halted {
            assert_eq!(result.halt_signal, 0x600d);
            complete = true;
            break;
        }
    }
    assert!(
        complete && rows.len() == 300,
        "bounded native run incomplete"
    );
    let maximum = *rows.iter().max().unwrap();
    let mean = rows.iter().sum::<u64>() as f64 / rows.len() as f64;
    println!("audio mixer: mean={mean:.1} max={maximum} native cycles, baseline={baseline}");
    if let Some(out) = std::env::var_os("TANKRACER_AUDIO_REPORT") {
        std::fs::write(
            out,
            serde_json::to_vec_pretty(&serde_json::json!({
                "baseline":baseline,"frames":rows,"mean_cycles":mean,"max_cycles":maximum,
                "backend":"native CPU/cache/SDRAM with controlled Display mailbox peer",
                "scope":"Mixer::update plus new canonical collision publication; excludes rendering"
            }))
            .unwrap(),
        )
        .unwrap();
    }
}

const STUBS: &str = r#"
use crate::dsl_rt::*;
mod race_audio;
mod rate_control;
mod integer;
struct AssetBytes { first_sector:u16,sector_count:u16,byte_len_lo:u16,byte_len_hi:u16 }
mod scene_parent;
mod player_world;
"#;
const SCENE: &str = r#"
 use crate::dsl_rt::*;
 pub struct Ground { pub material0:fix32,pub material1:fix32,pub has_extra:fix32 }
 pub struct Car { pub drive:Array<u16>,pub motion:Array<u16>,pub blast:Array<u16>,pub visible:bool,pub ground:Ground }
 pub struct State { pub cars:Array<Car>,pub slots:Array<u16> }
"#;
const PLAYER: &str = r#"
 use crate::dsl_rt::*;
 pub struct Weapons { pub explosion_world:Array<u16> }
 pub struct Player { pub clock:Buf<u16,6>,pub weapons:Weapons }
"#;
const PROTOCOL: &str = "fn main(){race_audio::exercise();halt(0x600d);}";
const SHIELD: &str = "fn main(){race_audio::shield_test();halt(0x600d);}";
const SHIELD_EXERCISE: &str = r#"
pub fn shield_test(){
 let drive:Buf<u16,32>=Buf::new([0;32]);let slots:Buf<u16,1>=Buf::new([0]);
 let cars:Buf<scene_parent::Car,1>=Buf::new([scene_parent::Car{drive:drive.as_array(),motion:drive.as_array(),blast:drive.as_array(),visible:true,ground:scene_parent::Ground{material0:fix32::zero(),material1:fix32::zero(),has_extra:fix32::zero()}}]);
 let state=scene_parent::State{cars:cars.as_array(),slots:slots.as_array()};
 let mut player=player_world::Player{clock:Buf::new([3000,0,0,0,0,0]),weapons:player_world::Weapons{explosion_world:drive.as_array()}};
 let frame:Buf<u16,54>=Buf::new([0;54]);
 frame.as_array()[0u16]=33;input(frame.as_array());
 start();let mut mix=Mixer::new();
 dev_send(7,1,0);mix.update(&state,&player,0,false);
 if !(dev_recv(7,14)==667 && dev_recv(7,3)==4096+88) {halt(1);}
 player.clock.as_array()[0u16]=0;
 let mut i=0u16;
 while i<132 {dev_send(7,0,0);mix.update(&state,&player,0,false);i+=1;}
 pickup();dev_send(7,1,0);mix.update(&state,&player,0,false);
 prepare(fix32::zero(),fix32::from_words(1,0),fix32::from_words(1,0));
 i=0;
 while i<96 {
  dev_send(7,0,0);
  if i==12 {fire(4);explosion();pickup();}
  if i==63 {pickup();}
  mix.update(&state,&player,if i==36 {256} else {0},false);
  if i==0 {if !(mix.weapon.clip==SFX_PICKUP) {halt(2);}}
  if i==12 {if !(mix.weapon.clip==SFX_CANNON && mix.impact.clip==SFX_BLAST) {halt(3);}}
  if i==64 {if !(mix.weapon.clip==SFX_PICKUP || mix.impact.clip==SFX_PICKUP) {halt(4);}}
  if i>=10 {if !(dev_recv(7,3)==4096+56 && dev_recv(7,0)==4096+24) {halt(5);}}
  i+=1;
 }
 if !(mix.shield_hz==30000 && dev_recv(7,14)==rate_control::shield_step(30000)) {halt(6);}
 let writes=dev_recv(7,7);
 prepare(fix32::zero(),fix32::from_words(4,0),fix32::from_words(1,0));
 i=0;
 while i<155 {
  dev_send(7,0,0);mix.update(&state,&player,0,false);
  if i==15 {if !(mix.shield_hz==28350 && dev_recv(7,14)<3000) {halt(7);}}
  i+=1;
 }
 if !(mix.shield_hz==15000 && dev_recv(7,14)==rate_control::shield_step(15000)) {halt(8);}
 if !(dev_recv(7,7)==writes && dev_recv(7,12)!=0) {halt(9);}
 prepare(fix32::zero(),fix32::zero(),fix32::zero());
 dev_send(7,1,0);mix.update(&state,&player,0,false);
 if !(dev_recv(7,3)==physical_page(0)) {halt(10);}
 // A chattering hard contact must not rewind the same attack.
 mix.stop();
 i=0;
 while i<18 {
  if i%3==0 {contact_signal(GROUND|HARD_GROUND,14,0,0);}
  dev_send(7,1,0);mix.update(&state,&player,0,false);
  if i>5 && mix.impact.clip!=0 {halt(11);}
  i+=1;
 }
 i=0;
 while i<6 {dev_send(7,1,0);mix.update(&state,&player,0,false);i+=1;}
 contact_signal(GROUND|HARD_GROUND,14,0,0);
 dev_send(7,1,0);mix.update(&state,&player,0,false);
 if mix.impact.clip!=SFX_HARD_CRASH {halt(12);}
 // Page order must not collapse to the old two-page loop.
 let mut bed=quiet();
 let mut pattern=0u16;
 i=0;
 while i<16 {
  dev_send(7,1,0);bed.pump(3,dev_recv(3,7),SFX_SKID);
  if dev_recv(7,3)==physical_page((SFX_SKID&255)+1) {pattern |= 1u16<<i;}
  i+=1;
 }
 if pattern!=0xccd2 {halt(13);}
 mix.stop();
}
"#;
const EXERCISE: &str = r#"
pub fn exercise(){
 let countdown_drive:Buf<u16,32>=Buf::new([0;32]);let countdown_slots:Buf<u16,1>=Buf::new([0]);
 let countdown_cars:Buf<scene_parent::Car,1>=Buf::new([scene_parent::Car{drive:countdown_drive.as_array(),motion:countdown_drive.as_array(),blast:countdown_drive.as_array(),visible:true,ground:scene_parent::Ground{material0:fix32::zero(),material1:fix32::zero(),has_extra:fix32::zero()}}]);
 let countdown_state=scene_parent::State{cars:countdown_cars.as_array(),slots:countdown_slots.as_array()};
 let mut countdown_player=player_world::Player{clock:Buf::new([3000,0,0,0,1,0]),weapons:player_world::Weapons{explosion_world:countdown_drive.as_array()}};
 let mut countdown_mix=Mixer::new();
 dev_send(7,1,0);countdown_mix.update(&countdown_state,&countdown_player,0,false);assert!(countdown_mix.signal==1 && countdown_mix.feedback.clip==SFX_COUNT);
 countdown_player.clock.as_array()[0u16]=2000;
 dev_send(7,1,0);countdown_mix.update(&countdown_state,&countdown_player,0,false);assert!(countdown_mix.signal==2 && countdown_mix.feedback.clip==SFX_COUNT);
 let countdown_cursor=countdown_mix.feedback.cursor;
 countdown_player.clock.as_array()[0u16]=1500;countdown_player.clock.as_array()[4u16]=2;
 dev_send(7,1,0);countdown_mix.update(&countdown_state,&countdown_player,0,false);assert!(countdown_mix.signal==2 && countdown_mix.feedback.cursor==countdown_cursor+1);
 countdown_player.clock.as_array()[0u16]=1000;
 dev_send(7,1,0);countdown_mix.update(&countdown_state,&countdown_player,0,false);assert!(countdown_mix.signal==3 && countdown_mix.feedback.clip==SFX_COUNT);
 countdown_player.clock.as_array()[0u16]=0;
 dev_send(7,1,0);countdown_mix.update(&countdown_state,&countdown_player,0,false);assert!(countdown_mix.signal==4 && countdown_mix.feedback.clip==SFX_GO);
 countdown_mix.stop();dev_send(7,1,0);

 // Exercise each extent, wrapping, pitch changes and mailbox backpressure.
 let mut v=quiet();let mut i=0u16;
 while i<ENGINE_BINS {
  let target=ENGINE_CLIPS.as_array()[i];
  let first=target&255;let end=target>>8;
  let mut at=first;
  while at<=end {
   dev_send(7,1,0);v.pump_gain(0,dev_recv(3,7),target,10);
   let expected=if at==end { first } else { at };
   assert!(dev_recv(7,0)==1+expected);
   let cursor=v.cursor;let writes=dev_recv(7,4);
   v.pump_gain(0,4,0,0);assert!(v.cursor==cursor && dev_recv(7,4)==writes);
   at+=1;
  }
  i+=1;
 }
 let mut bed=quiet();i=0;
 while i<15 {
  dev_send(7,1,0);bed.pump(3,dev_recv(3,7),SFX_SKID);
  assert!(dev_recv(7,3)==1+(SFX_SKID&255)+(i%2));i+=1;
 }
 bed.request_gain(SFX_PICKUP,28);i=SFX_PICKUP&255;
 while i<SFX_PICKUP>>8 {
  dev_send(7,1,0);bed.service_gain(3,dev_recv(3,7));bed.pump(3,dev_recv(3,7),SFX_SKID);
  assert!(dev_recv(7,3)==1+i);i+=1;
 }
 dev_send(7,1,0);bed.service_gain(3,dev_recv(3,7));
 assert!(dev_recv(7,12)==1820);
 bed.pump_gain(3,dev_recv(3,7),SFX_SKID,2);
 assert!(dev_recv(7,12)==1820);
 dev_send(7,1,0);bed.service_gain(3,dev_recv(3,7));assert!(dev_recv(7,12)==130);
 bed.pump(3,dev_recv(3,7),0);assert!(dev_recv(7,3)==1);
 let drive:Buf<u16,32>=Buf::new([0;32]);let slots:Buf<u16,1>=Buf::new([0]);
 let cars:Buf<scene_parent::Car,1>=Buf::new([scene_parent::Car{drive:drive.as_array(),motion:drive.as_array(),blast:drive.as_array(),visible:true,ground:scene_parent::Ground{material0:fix32::from_words(1,0),material1:fix32::zero(),has_extra:fix32::zero()}}]);
 let state=scene_parent::State{cars:cars.as_array(),slots:slots.as_array()};
 let mut player=player_world::Player{clock:Buf::new([3000,0,0,0,0,0]),weapons:player_world::Weapons{explosion_world:drive.as_array()}};
 let aux:Buf<u16,36>=Buf::new([0;36]);let frame:Buf<u16,54>=Buf::new([0;54]);
 frame.as_array()[0u16]=34;input(frame.as_array());let mut mix=Mixer::new();
 prepare(fix32::from_words(0,1),fix32::zero(),fix32::zero());
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.motor.clip==SFX_ENGINE_04);
 // Frame 201 uses the powertrain even while not driving. Adjacent bins have hysteresis.
 fix32::store_words(frame.as_array(),52,fix32::from_words(201,0));input(frame.as_array());
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.motor.clip==SFX_ENGINE_00);
 fix32::store_words(drive.as_array(),16,fix32::from_words(9215,0));
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.motor.clip==SFX_ENGINE_00);
 fix32::store_words(drive.as_array(),16,fix32::from_words(9216,0));
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.motor.clip==SFX_ENGINE_01);
 fix32::store_words(drive.as_array(),16,fix32::from_words(7169,0));
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.motor.clip==SFX_ENGINE_01);
 fix32::store_words(drive.as_array(),16,fix32::from_words(7168,0));
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.motor.clip==SFX_ENGINE_00);
 // Crossing an integer floor must not hold the old bin or skip the middle bin.
 fix32::store_words(drive.as_array(),16,fix32::from_words(16384,0));
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.motor.clip==SFX_ENGINE_01);
 fix32::store_words(drive.as_array(),16,fix32::from_words(32768,0));
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.motor.clip==SFX_ENGINE_02);
 fix32::store_words(drive.as_array(),16,fix32::from_words(16000,0));
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.motor.clip==SFX_ENGINE_01);
 fix32::store_words(drive.as_array(),16,fix32::zero());
 // Countdown RPM stops being authoritative once driving is enabled.
 fix32::store_words(frame.as_array(),6,fix32::from_words(1,0));input(frame.as_array());
 dev_send(7,1,0);fire(8);mix.update(&state,&player,0,false);assert!(!mix.weapon.busy());assert!(mix.motor.clip==SFX_ENGINE_00);
 dev_send(7,1,0);fire(5);mix.update(&state,&player,0,false);assert!(mix.weapon.clip==SFX_CONCUSSION);
 dev_send(7,1,0);fire(7);mix.update(&state,&player,0,false);let cursor=mix.weapon.cursor;
 mix.update(&state,&player,0,false);fire(7);mix.update(&state,&player,0,false);assert!(mix.weapon.cursor==cursor);
 dev_send(7,1,0);explosion();mix.update(&state,&player,0,false);assert!(mix.impact.clip==SFX_BLAST);
 fix32::store_words(aux.as_array(),4,fix32::from_words(6784,6));
 dev_send(7,1,0);contact(aux.as_array(),fix32::zero());mix.update(&state,&player,0,false);assert!(mix.impact.clip==SFX_HARD_COLLIDE);
 player.clock.as_array()[0u16]=0;player.clock.as_array()[4u16]=4;dev_send(7,1,0);mix.update(&state,&player,0,false);
 pickup();mix.update(&state,&player,0,false);assert!(mix.feedback.clip==SFX_GO && mix.feedback.cue_gain==28);
 mix.stop();dev_send(7,1,0);assert!(dev_recv(7,0)==1 && dev_recv(7,1)==1 && dev_recv(7,2)==1 && dev_recv(7,3)==1);
 assert!(dev_recv(7,9)==0 && dev_recv(7,10)==0 && dev_recv(7,11)==0 && dev_recv(7,12)==0);
 player.clock.as_array()[4u16]=0;
 fix32::store_words(drive.as_array(),24,fix32::from_words(61000,0));
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.skid);
 fix32::store_words(drive.as_array(),24,fix32::from_words(55000,0));
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.skid);
 fix32::store_words(drive.as_array(),24,fix32::from_words(50000,0));
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(!mix.skid);
 assert!(scaled_gain(fix32::from_words(40000,0),4)>scaled_gain(fix32::from_words(10000,0),4));
 dev_send(7,1,0);mix.update(&state,&player,256,false);assert!(mix.feedback.clip==SFX_HORN);
 pickup();mix.update(&state,&player,256,false);assert!(mix.feedback.clip==SFX_PICKUP);
 // Persistent audible contact advances its body; weak contact stays silent.
 mix.stop();fix32::store_words(aux.as_array(),4,fix32::zero());
 fix32::store_words(aux.as_array(),10,fix32::from_words(34465,1));
 dev_send(7,1,0);contact(aux.as_array(),fix32::zero());mix.update(&state,&player,0,false);assert!(!mix.impact.busy());
 dev_send(7,1,0);mix.update(&state,&player,0,false);
 dev_send(7,1,0);contact(aux.as_array(),fix32::zero());explosion();mix.update(&state,&player,0,false);assert!(mix.impact.clip==SFX_BLAST);
 mix.stop();dev_send(7,1,0);mix.update(&state,&player,0,false);

 fix32::store_words(aux.as_array(),10,fix32::from_words(3392,3));
 dev_send(7,1,0);mix.update(&state,&player,0,false);
 dev_send(7,1,0);contact(aux.as_array(),fix32::zero());mix.update(&state,&player,0,false);
 assert!(mix.impact.clip==SFX_CRASH);let cursor=mix.impact.cursor;
 dev_send(7,1,0);contact(aux.as_array(),fix32::zero());mix.update(&state,&player,0,false);assert!(mix.impact.cursor==cursor+1);
 // Hard ground and a real penetration landing have different attacks.
 fix32::store_words(aux.as_array(),10,fix32::from_words(6785,6));
 dev_send(7,1,0);contact(aux.as_array(),fix32::zero());mix.update(&state,&player,0,false);assert!(mix.impact.clip==SFX_HARD_CRASH);
 dev_send(7,1,0);contact(aux.as_array(),fix32::from_words(4608,122));mix.update(&state,&player,0,false);assert!(mix.impact.clip==SFX_LAND);
 // Reverse follows input, even while velocity is still forwards, and repeats.
 mix.stop();fix32::store_words(drive.as_array(),4,fix32::from_words(2000,0));
 fix32::store_words(frame.as_array(),38,-fix32::from_words(1,0));input(frame.as_array());
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.feedback.clip==SFX_REVERSE);
 i=0;while i<31 {dev_send(7,1,0);mix.update(&state,&player,0,false);i+=1;}
 assert!(mix.reverse_ms>900 && mix.feedback.clip==SFX_REVERSE);
 dev_send(7,1,0);mix.update(&state,&player,256,false);assert!(mix.feedback.clip==SFX_HORN);
 fix32::store_words(frame.as_array(),38,fix32::zero());input(frame.as_array());mix.stop();
 // Water needs no velocity gate; shield follows its own canonical state.
 let mut rows=cars.as_array();rows[0u16].ground.has_extra=fix32::from_words(1,0);
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.feedback.clip==SFX_WATER);
 prepare(fix32::zero(),fix32::zero(),fix32::from_words(1,0));
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.feedback.clip==SFX_SHIELD);
 i=0;prepare(fix32::zero(),fix32::from_words(4,0),fix32::from_words(1,0));
 while i<50 {dev_send(7,1,0);mix.update(&state,&player,0,false);i+=1;}
 assert!(mix.feedback.clip==SFX_SHIELD_LOW);
 dev_send(7,1,0);pickup();mix.update(&state,&player,0,false);assert!(mix.feedback.clip==SFX_PICKUP);
 prepare(fix32::zero(),fix32::zero(),fix32::zero());rows[0u16].ground.has_extra=fix32::zero();
 mix.stop();dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.feedback.clip==0);
 turret(true);prepare(fix32::zero(),fix32::zero(),fix32::zero());
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.feedback.clip==SFX_TURRET);
 turret(false);dev_send(7,1,0);mix.update(&state,&player,96,false);assert!(mix.feedback.clip==0);
 fix32::store_words(drive.as_array(),16,fix32::from_words(0,2));rows[0u16].ground.material1=fix32::from_words(8,0);
 dev_send(7,1,0);mix.update(&state,&player,0,false);assert!(mix.impact.clip==SFX_SURFACE);

}
"#;
const BENCH: &str = r#"
fn main(){
 let drive:Buf<u16,32>=Buf::new([0;32]);let slots:Buf<u16,1>=Buf::new([0]);
 let cars:Buf<scene_parent::Car,1>=Buf::new([scene_parent::Car{drive:drive.as_array(),motion:drive.as_array(),blast:drive.as_array(),visible:true,ground:scene_parent::Ground{material0:fix32::from_words(1,0),material1:fix32::zero(),has_extra:fix32::zero()}}]);
 let state=scene_parent::State{cars:cars.as_array(),slots:slots.as_array()};
 let mut player=player_world::Player{clock:Buf::new([0;6]),weapons:player_world::Weapons{explosion_world:drive.as_array()}};
 let aux:Buf<u16,36>=Buf::new([0;36]);
 let mut mix=race_audio::Mixer::new();let mut i=0u16;
 while i<300 {
  dev_send(7,0,i);
  fix32::store_words(drive.as_array(),16,fix32::from_words(i*1024,2));
  fix32::store_words(drive.as_array(),24,fix32::from_words(i*1024,0));
  if i==30 || i==90 || i==180 {race_audio::fire(3);}
  if i==45 || i==145 {race_audio::fire(7);}
  if i==60 || i==190 {race_audio::pickup();}
  if i<90 {player.clock.as_array()[4u16]=1+i/30;}
  else {player.clock.as_array()[4u16]=4;}
  dev_send(7,11,0);
  // COLLISION_PROBE
  mix.update(&state,&player,0,false);dev_send(7,11,1);
  i+=1;
 }
 halt(0x600d);
}
"#;
