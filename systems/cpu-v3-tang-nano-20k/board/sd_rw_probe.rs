//! Explicitly destructive test image for a disposable card. Never run at boot in a normal app.
//! Save and restore LBAs 65535 and 65536 on success. Losing power can leave test patterns.
use crate::dsl_rt::*;
mod device_abi;
mod sd_raw;
use device_abi::*;
static ORIGINAL: Buf<u16, 512> = Buf::new([0; 512]);
static PATTERN: Buf<u16, 512> = Buf::new([0; 512]);
static CHECK: Buf<u16, 512> = Buf::new([0; 512]);
fn tx(v: u16) {
    while dev_recv(SYSTEM_CONTROL_DEVICE, SYSCTL_UART_STATUS) & 1 != 0 {}
    dev_send(SYSTEM_CONTROL_DEVICE, SYSCTL_UART_TX_DATA, v & 255);
}
fn word(v: u16) {
    tx(v);
    tx(v >> 8);
}
fn verify(card: &mut sd_raw::Card, expected: Array<u16>, kib: fix32) -> u16 {
    let status = card.init(3000);
    if status != 0 {
        return status;
    }
    let now = card.capacity_kib();
    if now.lo_bits() != kib.lo_bits() || now.hi_bits() != kib.hi_bits() {
        return 16;
    }
    let status = card.read_sectors(fix32::from_words(65535, 0), 2, CHECK.as_array(), 512, 65535);
    if status != 0 {
        return status;
    }
    dev_send(SYSTEM_CONTROL_DEVICE, D_CLEAN_ALL, 0);
    dev_send(SYSTEM_CONTROL_DEVICE, D_INVALIDATE_ALL, 0);
    let mut i = 0u16;
    while i < 512 {
        if CHECK[i] != expected[i] {
            return 17;
        }
        i += 1;
    }
    0
}
fn main() {
    let mut card = sd_raw::Card::new();
    let mut status = card.init(3000);
    let kib = card.capacity_kib();
    let start = fix32::from_words(65535, 0);
    let mut step = 1u16;
    if status == 0 {
        step = 2;
        status = card.read_sectors(start, 2, ORIGINAL.as_array(), 512, 65535);
    }
    let mut pass = 0u16;
    while status == 0 && pass < 2 {
        let mut i = 0u16;
        let mut x = if pass == 0 { 0x3ca5u16 } else { 0xc35au16 };
        while i < 512 {
            PATTERN[i] = x;
            x += 0x7137;
            i += 1;
        }
        step = 3 + pass * 2;
        status = card.write_sectors(start, 2, PATTERN.as_array(), 512, 65535);
        if status == 0 {
            step += 1;
            status = verify(&mut card, PATTERN.as_array(), kib);
        }
        pass += 1;
    }
    if status == 0 {
        step = 7;
        status = card.write_sectors(start, 2, ORIGINAL.as_array(), 512, 65535);
        if status == 0 {
            step = 8;
            status = verify(&mut card, ORIGINAL.as_array(), kib);
        }
    }
    let mut serial = 0u16;
    loop {
        tx(84);
        tx(70);
        tx(82);
        tx(87);
        word(status);
        word(step);
        word(kib.lo_bits());
        word(kib.hi_bits());
        word(serial);
        word(status ^ step ^ kib.lo_bits() ^ kib.hi_bits() ^ serial ^ 0x5aa5);
        serial += 1;
        let ms = dev_recv(SYSTEM_CONTROL_DEVICE, SYSCTL_MILLISECONDS);
        while dev_recv(SYSTEM_CONTROL_DEVICE, SYSCTL_MILLISECONDS) - ms < 100 {}
    }
}
