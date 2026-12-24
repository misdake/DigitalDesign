//! Compact, software-controlled SPI device. Board routing is an explicit owner task.
use crate::{Hardware, Module, ModuleIo};
use digital_design_circuit::{CircuitWires, Wire, Wires};

#[derive(Clone, ModuleIo)]
pub struct SdSpiInput {
    pub rstn: Wire,
    pub device_index: Wires<3>,
    pub device_channel: Wires<4>,
    pub device_read_enable: Wire,
    pub device_write_enable: Wire,
    pub device_write_data: Wires<16>,
    pub sd_miso: Wire,
}
#[derive(Clone, ModuleIo)]
pub struct SdSpiOutput {
    pub device_read_data: Wires<16>,
    pub sd_clk: Wire,
    pub sd_mosi: Wire,
    pub sd_cs_n: Wire,
}
#[derive(Hardware)]
#[hardware(namespace = "components/sd")]
pub struct SdSpiDevice;
impl Module for SdSpiDevice {
    type Input = SdSpiInput;
    type Output = SdSpiOutput;
    type EmuState = ();
    const USES_MAIN_CLOCK: bool = true;
    const EMU_AVAILABLE: bool = false;
    fn execute_emu(_: &mut (), _: &mut CircuitWires, _: &Self::Input, _: &Self::Output) {
        panic!("SdSpiDevice uses the independently verified, cycle-scheduled SPI peer")
    }
    fn verilog_source() -> Option<String> {
        Some(include_str!("sd_spi.v").to_owned())
    }
    fn verilog_testbench() -> Option<String> {
        Some(include_str!("sd_spi_tb.v").to_owned())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "bounded compact SPI register and serial contract; requires Icarus"]
    fn compact_spi_protocol_in_iverilog() {
        digital_design_hardware::verify_verilog_with_iverilog::<super::SdSpiDevice>().unwrap();
    }
}
