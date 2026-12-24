//! Board-only sequential reader. The generic random-access SPI primitive
//! remains available to systems with non-contiguous Flash requests.
use digital_design_circuit::{CircuitWires, Wire, Wires};
use digital_design_hardware::{Hardware, Module, ModuleIo, SpiFlash, TargetResourceRequest};

#[derive(Clone, ModuleIo)]
pub struct StreamInput {
    pub start: Wire,
    pub stop: Wire,
    pub length: Wires<24>,
    pub data_ready: Wire,
    pub flash_miso: Wire,
}

#[derive(Clone, ModuleIo)]
pub struct StreamOutput {
    pub data_valid: Wire,
    pub data: Wires<8>,
    pub error: Wire,
    pub flash_clk: Wire,
    pub flash_cs_n: Wire,
    pub flash_mosi: Wire,
}

#[derive(Hardware)]
#[hardware(namespace = "components/boot", target_leaf)]
pub(super) struct BootFlashStream;
impl Module for BootFlashStream {
    type Input = StreamInput;
    type Output = StreamOutput;
    type EmuState = ();
    const USES_MAIN_CLOCK: bool = true;
    const EMU_AVAILABLE: bool = false;
    fn target_resources() -> Vec<TargetResourceRequest> {
        vec![TargetResourceRequest::new(SpiFlash)]
    }
    fn execute_emu(_: &mut (), _: &mut CircuitWires, _: &Self::Input, _: &Self::Output) {
        panic!("cold SPI stream requires a serial peer")
    }
    fn verilog_source() -> Option<String> {
        Some(include_str!("flash_stream.v").to_owned())
    }
    fn verilog_testbench() -> Option<String> {
        Some(include_str!("flash_stream_tb.v").to_owned())
    }
}

#[test]
#[ignore = "delayed SPI peer, stalls, record boundaries and capacity"]
fn sequential_flash_in_verilog() {
    digital_design_hardware::verify_verilog_with_iverilog::<BootFlashStream>().unwrap();
}
