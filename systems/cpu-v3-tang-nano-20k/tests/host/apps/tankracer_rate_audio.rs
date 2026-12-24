//! Actual Display model against an external, sealed RCC command recording.
use cpu_v3::Device;
use cpu_v3_tang_nano_20k::DisplayDevice;
use std::path::PathBuf;

#[test]
#[ignore = "requires TANKRACER_RATE_REPLAY with retained RCC replay assets"]
fn display_matches_all_twenty_seconds_of_rcc_commands() {
    let root =
        PathBuf::from(std::env::var_os("TANKRACER_RATE_REPLAY").expect("TANKRACER_RATE_REPLAY"));
    let bank = root.join("bank");
    let mut memory = vec![0; 4 * 1024 * 1024];
    let mut load = |file: PathBuf, byte_address: usize| {
        let bytes = std::fs::read(file).unwrap();
        assert_eq!(bytes.len() % 2, 0);
        for (index, word) in bytes.as_chunks::<2>().0.iter().enumerate() {
            memory[byte_address / 2 + index] = u16::from_le_bytes([word[0], word[1]]);
        }
    };
    load(bank.join("race.pcm"), 128 * 8192);
    let resources: serde_json::Value =
        serde_json::from_slice(&std::fs::read(bank.join("resources.json")).unwrap()).unwrap();
    for row in resources.as_array().unwrap() {
        load(
            bank.join(row["file"].as_str().unwrap()),
            row["address"].as_u64().unwrap() as usize,
        );
    }
    let commands: Vec<[u32; 3]> =
        serde_json::from_slice(&std::fs::read(root.join("hardware-controls.json")).unwrap())
            .unwrap();
    assert!(commands.windows(2).all(|pair| pair[0][0] <= pair[1][0]));
    assert!(commands.iter().all(|command| command[0] % 800 == 0));
    let expected = std::fs::read(root.join("hardware.wav")).unwrap();
    assert_eq!(&expected[..4], b"RIFF");
    assert_eq!(&expected[36..40], b"data");
    assert_eq!(expected.len(), 44 + 960000 * 4);
    let mut device = DisplayDevice::default();
    let mut cursor = 0;
    let mut recorded = Vec::with_capacity(expected.len());
    recorded.extend_from_slice(&expected[..44]);
    // A fixed refresh bound; audio peeks never execute unbounded CPU work.
    for refresh in 0..1200 {
        let sample = refresh * 800;
        while cursor < commands.len() && commands[cursor][0] == sample {
            let command = commands[cursor];
            device.write(&mut memory, command[1] as u8, command[2] as u16);
            cursor += 1;
        }
        let audio = device.audio_refresh(&memory);
        assert_eq!(audio, device.audio_refresh(&memory), "peek changed phase");
        for pair in audio {
            for value in pair {
                recorded.extend_from_slice(&value.to_le_bytes());
            }
        }
        device.advance_frame();
    }
    assert_eq!(cursor, commands.len());
    assert_eq!(
        recorded, expected,
        "functional Display differs from independent hardware renderer"
    );
    std::fs::write(root.join("simulator.wav"), recorded).unwrap();
    println!(
        "PASS 960000 stereo samples, 1200 refreshes, {} real RCC control writes",
        cursor
    );
}
