//! Raw SDSC/SDHC/SDXC SPI driver for the compact Device1 shifter.
//! LBA values use fix32 as an opaque pair of u16 words, not a fixed-point value.
use crate::dsl_rt::*;

pub const OK: u16 = 0;
pub const TRANSFER_TIMEOUT: u16 = 1;
pub const RESPONSE_TIMEOUT: u16 = 2;
pub const BAD_RESPONSE: u16 = 3;
pub const UNSUPPORTED_CARD: u16 = 4;
pub const INIT_TIMEOUT: u16 = 5;
pub const TOKEN_TIMEOUT: u16 = 6;
pub const DATA_ERROR: u16 = 7;
pub const INVALID_BUFFER: u16 = 8;
pub const NOT_READY: u16 = 9;
pub const CRC_ERROR: u16 = 10;
pub const ADDRESS_OVERFLOW: u16 = 11;
pub const BAD_CSD: u16 = 12;
pub const WRITE_REJECTED: u16 = 13;
pub const BUSY_TIMEOUT: u16 = 14;
pub const WRITE_FAILED: u16 = 15;
const DEVICE: u16 = 1;
const BYTE_ERROR: u16 = 256;
const TRANSFER_POLLS: u16 = 4096;
const RESPONSE_POLLS: u16 = 64;

pub struct Card {
    initialized: bool,
    fast: bool,
    block_addressed: bool,
    last: fix32,
}
impl Card {
    pub fn new() -> Self {
        Self {
            initialized: false,
            fast: false,
            block_addressed: false,
            last: fix32::from_words(0, 0),
        }
    }
    fn configure(&self, selected: bool, byte: bool) {
        let mut value = if self.fast { 2u16 } else { 0u16 };
        if selected {
            value |= 1;
        }
        if byte {
            value |= 4;
        }
        dev_send(DEVICE, 1, value);
    }
    fn byte(&self, value: u16) -> u16 {
        dev_send(DEVICE, 0, value);
        let mut left = TRANSFER_POLLS;
        while dev_recv(DEVICE, 1) & 1 != 0 {
            if left == 0 {
                return BYTE_ERROR;
            }
            left -= 1;
        }
        dev_recv(DEVICE, 0)
    }
    fn cleanup(&mut self, error: u16) -> u16 {
        // Abort is independent of busy and provides a software-owned reset.
        dev_send(DEVICE, 2, 1);
        self.initialized = false;
        self.last = fix32::from_words(0, 0);
        self.fast = false;
        error
    }
    fn release(&self) -> bool {
        self.configure(false, true);
        self.byte(255) != BYTE_ERROR
    }
    fn crc7(&self, mut crc: u16, mut value: u16) -> u16 {
        let mut left = 8u16;
        while left != 0 {
            let bit = ((crc >> 6) ^ (value >> 7)) & 1;
            crc = (crc << 1) & 127;
            if bit != 0 {
                crc ^= 9;
            }
            value = (value << 1) & 255;
            left -= 1;
        }
        crc
    }
    // CRC16-CCITT. Consume the low byte first (SPI wire order).
    // Fold each byte into the three taps of polynomial 0x1021.
    // In the second step XOR before shifting to extract the high byte.
    #[inline]
    fn crc_word(&self, crc: u16, value: u16) -> u16 {
        let byte = (crc >> 8) ^ (value & 255);
        let x = byte ^ (byte >> 4);
        let mid = (crc << 8) ^ (x << 12) ^ (x << 5) ^ x;
        let byte = (mid ^ value) >> 8;
        let x = byte ^ (byte >> 4);
        (mid << 8) ^ (x << 12) ^ (x << 5) ^ x
    }
    fn command(&self, command: u16, high: u16, low: u16, known_crc: u16) -> u16 {
        let mut crc = known_crc;
        if known_crc == 1 {
            crc = self.crc7(0, 64 | command);
            crc = self.crc7(crc, high >> 8);
            crc = self.crc7(crc, high & 255);
            crc = self.crc7(crc, low >> 8);
            crc = self.crc7(crc, low & 255);
            crc = (crc << 1) | 1;
        }
        self.configure(true, true);
        if self.byte(255) == BYTE_ERROR
            || self.byte(64 | command) == BYTE_ERROR
            || self.byte(high >> 8) == BYTE_ERROR
            || self.byte(high & 255) == BYTE_ERROR
            || self.byte(low >> 8) == BYTE_ERROR
            || self.byte(low & 255) == BYTE_ERROR
            || self.byte(crc) == BYTE_ERROR
        {
            return BYTE_ERROR;
        }
        let mut left = RESPONSE_POLLS;
        while left != 0 {
            let value = self.byte(255);
            if value == BYTE_ERROR {
                return BYTE_ERROR;
            }
            if value & 128 == 0 {
                return value;
            }
            left -= 1;
        }
        257
    }
    fn response_error(&mut self, value: u16) -> u16 {
        self.cleanup(if value == BYTE_ERROR {
            TRANSFER_TIMEOUT
        } else if value == 257 {
            RESPONSE_TIMEOUT
        } else {
            BAD_RESPONSE
        })
    }
    /// Caller guarantees stable card power before entry. Idle clocks are slow.
    /// init_attempts is explicit so no card can trap the loader indefinitely.
    pub fn init(&mut self, init_attempts: u16) -> u16 {
        self.cleanup(OK);
        if init_attempts == 0 {
            return INIT_TIMEOUT;
        }
        self.configure(false, true);
        let mut clocks = 10u16;
        while clocks != 0 {
            if self.byte(255) == BYTE_ERROR {
                return self.cleanup(TRANSFER_TIMEOUT);
            }
            clocks -= 1;
        }
        let mut response = self.command(0, 0, 0, 149);
        if response != 1 {
            return self.response_error(response);
        }
        if !self.release() {
            return self.cleanup(TRANSFER_TIMEOUT);
        }
        response = self.command(8, 0, 426, 135);
        if response >= BYTE_ERROR {
            return self.response_error(response);
        }
        // R1 idle + illegal command is the SD v1 response, without R7.
        let legacy = response == 5;
        if !legacy {
            if response != 1 {
                return self.cleanup(UNSUPPORTED_CARD);
            }
            let r0 = self.byte(255);
            let r1 = self.byte(255);
            let r2 = self.byte(255);
            let r3 = self.byte(255);
            if r0 == BYTE_ERROR || r1 == BYTE_ERROR || r2 == BYTE_ERROR || r3 == BYTE_ERROR {
                return self.cleanup(TRANSFER_TIMEOUT);
            }
            if r0 != 0 || r1 != 0 || r2 != 1 || r3 != 170 {
                return self.cleanup(UNSUPPORTED_CARD);
            }
        }
        if !self.release() {
            return self.cleanup(TRANSFER_TIMEOUT);
        }
        let mut left = init_attempts;
        loop {
            response = self.command(55, 0, 0, 1);
            if response > 1 {
                return self.response_error(response);
            }
            if !self.release() {
                return self.cleanup(TRANSFER_TIMEOUT);
            }
            response = self.command(41, if legacy { 0 } else { 16384 }, 0, 1);
            if response > 1 {
                return self.response_error(response);
            }
            if !self.release() {
                return self.cleanup(TRANSFER_TIMEOUT);
            }
            if response == 0 {
                break;
            }
            left -= 1;
            if left == 0 {
                return self.cleanup(INIT_TIMEOUT);
            }
        }
        response = self.command(58, 0, 0, 1);
        if response != 0 {
            return self.response_error(response);
        }
        let ocr = self.byte(255);
        let ocr1 = self.byte(255);
        let ocr2 = self.byte(255);
        let ocr3 = self.byte(255);
        if ocr == BYTE_ERROR || ocr1 == BYTE_ERROR || ocr2 == BYTE_ERROR || ocr3 == BYTE_ERROR {
            return self.cleanup(TRANSFER_TIMEOUT);
        }
        self.block_addressed = ocr & 64 != 0;
        if ocr & 128 == 0 || ocr1 & 48 == 0 || (legacy && self.block_addressed) {
            return self.cleanup(UNSUPPORTED_CARD);
        }
        if !self.release() {
            return self.cleanup(TRANSFER_TIMEOUT);
        }
        response = self.command(59, 0, 1, 1);
        if response != 0 {
            return self.response_error(response);
        }
        if !self.release() {
            return self.cleanup(TRANSFER_TIMEOUT);
        }
        if !self.block_addressed {
            response = self.command(16, 0, 512, 1);
            if response != 0 {
                return self.response_error(response);
            }
            if !self.release() {
                return self.cleanup(TRANSFER_TIMEOUT);
            }
        }
        self.fast = true;
        let status = self.read_csd();
        if status != OK {
            return status;
        }
        self.initialized = true;
        self.configure(false, true);
        OK
    }
    fn data_token(&mut self, token_polls: u16) -> u16 {
        let mut left = token_polls;
        loop {
            let token = self.byte(255);
            if token == BYTE_ERROR {
                return self.cleanup(TRANSFER_TIMEOUT);
            }
            if token == 254 {
                break;
            }
            if token != 255 {
                return self.cleanup(DATA_ERROR);
            }
            left -= 1;
            if left == 0 {
                return self.cleanup(TOKEN_TIMEOUT);
            }
        }
        OK
    }
    fn read_csd(&mut self) -> u16 {
        let response = self.command(9, 0, 0, 1);
        if response != 0 {
            return self.response_error(response);
        }
        let status = self.data_token(65535);
        if status != OK {
            return status;
        }
        let csd: Buf<u16, 16> = Buf::new([0; 16]);
        let mut i = 0u16;
        let mut crc = 0u16;
        while i < 16 {
            let a = self.byte(255);
            let b = self.byte(255);
            if a >= BYTE_ERROR || b >= BYTE_ERROR {
                return self.cleanup(TRANSFER_TIMEOUT);
            }
            csd.as_array()[i] = a;
            csd.as_array()[i + 1] = b;
            crc = self.crc_word(crc, a | (b << 8));
            i += 2;
        }
        let hi = self.byte(255);
        let lo = self.byte(255);
        if hi >= BYTE_ERROR || lo >= BYTE_ERROR || !self.release() {
            return self.cleanup(TRANSFER_TIMEOUT);
        }
        if crc != (hi << 8) | lo {
            return self.cleanup(CRC_ERROR);
        }
        let c = csd.as_array();
        // Inclusive last LBA also represents the 2 TiB endpoint without a 33-bit count.
        if self.block_addressed {
            if c[0u16] >> 6 != 1 || c[5u16] & 15 != 9 {
                return self.cleanup(BAD_CSD);
            }
            self.last = fix32::from_words(
                (c[9u16] << 10) | 1023,
                ((c[7u16] & 63) << 10) | (c[8u16] << 2) | (c[9u16] >> 6),
            );
        } else {
            let len = c[5u16] & 15;
            if c[0u16] >> 6 != 0 || len < 9 || len > 11 {
                return self.cleanup(BAD_CSD);
            }
            let size = ((c[6u16] & 3) << 10) | (c[7u16] << 2) | (c[8u16] >> 6);
            let mult = ((c[9u16] & 3) << 1) | (c[10u16] >> 7);
            let shift = len + mult - 7;
            let upper = size >> (16 - shift);
            if upper > 127 {
                return self.cleanup(BAD_CSD);
            }
            self.last = fix32::from_words((size << shift) | ((1u16 << shift) - 1), upper);
        }
        OK
    }
    /// Returns zero before a successful init. Interpret the bits as unsigned KiB.
    pub fn capacity_kib(&self) -> fix32 {
        if !self.initialized {
            return fix32::from_words(0, 0);
        }
        let mut hi = self.last.hi_bits() >> 1;
        let lo = ((self.last.lo_bits() >> 1) | (self.last.hi_bits() << 15)) + 1;
        if lo == 0 {
            hi += 1;
        }
        fix32::from_words(lo, hi)
    }
    fn fits(&self, lba: fix32, blocks: u16) -> bool {
        let end = lba.lo_bits() + (blocks - 1);
        let mut hi = lba.hi_bits();
        if end < lba.lo_bits() {
            if hi == 65535 {
                return false;
            }
            hi += 1;
        }
        hi < self.last.hi_bits() || (hi == self.last.hi_bits() && end <= self.last.lo_bits())
    }
    fn block_command(&self, cmd: u16, lba: fix32) -> u16 {
        let hi = lba.hi_bits();
        let lo = lba.lo_bits();
        if self.block_addressed {
            return self.command(cmd, hi, lo, 1);
        }
        self.command(cmd, (hi << 9) | (lo >> 7), lo << 9, 1)
    }
    /// Read one 512-byte sector. Only this destination range may be modified.
    /// token_polls is a bounded byte-clock budget, not a real-card latency promise.
    pub fn read_sector(
        &mut self,
        lba: fix32,
        mut output: Array<u16>,
        capacity: u16,
        offset: u16,
        token_polls: u16,
    ) -> u16 {
        if !self.initialized {
            return NOT_READY;
        }
        if capacity < 256 || offset > capacity - 256 || token_polls == 0 {
            return INVALID_BUFFER;
        }
        if !self.fits(lba, 1) {
            return ADDRESS_OVERFLOW;
        }
        let response = self.block_command(17, lba);
        if response != 0 {
            return self.response_error(response);
        }
        let status = self.data_token(token_polls);
        if status != OK {
            return status;
        }
        self.configure(true, false);
        let mut index = 0u16;
        let mut crc = 0u16;
        // Begin the following serial word before storing/checking this word.
        // The device retains its result, so no interrupt or receive FIFO is needed.
        dev_send(DEVICE, 0, 65535);
        while index < 256 {
            let mut polls = TRANSFER_POLLS;
            while dev_recv(DEVICE, 1) & 1 != 0 {
                if polls == 0 {
                    return self.cleanup(TRANSFER_TIMEOUT);
                }
                polls -= 1;
            }
            let value = dev_recv(DEVICE, 0);
            dev_send(DEVICE, 0, 65535);
            output[offset + index] = value;
            crc = self.crc_word(crc, value);
            index += 1;
        }
        // The last loop iteration already launched the two-byte CRC trailer.
        let mut polls = TRANSFER_POLLS;
        while dev_recv(DEVICE, 1) & 1 != 0 {
            if polls == 0 {
                return self.cleanup(TRANSFER_TIMEOUT);
            }
            polls -= 1;
        }
        let trailer = dev_recv(DEVICE, 0);
        if trailer != ((crc >> 8) | (crc << 8)) {
            return self.cleanup(CRC_ERROR);
        }
        if !self.release() {
            return self.cleanup(TRANSFER_TIMEOUT);
        }
        OK
    }
    /// Write one sector, wait for programming, then check both status bytes.
    pub fn write_sector(
        &mut self,
        lba: fix32,
        input: Array<u16>,
        capacity: u16,
        offset: u16,
        busy_polls: u16,
    ) -> u16 {
        if !self.initialized {
            return NOT_READY;
        }
        if capacity < 256 || offset > capacity - 256 || busy_polls == 0 {
            return INVALID_BUFFER;
        }
        if !self.fits(lba, 1) {
            return ADDRESS_OVERFLOW;
        }
        let response = self.block_command(24, lba);
        if response != 0 {
            return self.response_error(response);
        }
        if self.byte(255) == BYTE_ERROR || self.byte(254) == BYTE_ERROR {
            return self.cleanup(TRANSFER_TIMEOUT);
        }
        self.configure(true, false);
        let mut i = 0u16;
        let mut crc = 0u16;
        while i < 256 {
            let word = input[offset + i];
            dev_send(DEVICE, 0, (word << 8) | (word >> 8));
            crc = self.crc_word(crc, word);
            i += 1;
            let mut polls = TRANSFER_POLLS;
            while dev_recv(DEVICE, 1) & 1 != 0 {
                if polls == 0 {
                    return self.cleanup(TRANSFER_TIMEOUT);
                }
                polls -= 1;
            }
        }
        self.configure(true, true);
        if self.byte(crc >> 8) == BYTE_ERROR || self.byte(crc & 255) == BYTE_ERROR {
            return self.cleanup(TRANSFER_TIMEOUT);
        }
        let mut left = RESPONSE_POLLS;
        loop {
            let token = self.byte(255);
            if token == BYTE_ERROR {
                return self.cleanup(TRANSFER_TIMEOUT);
            }
            if token != 255 {
                if token & 31 == 11 {
                    return self.cleanup(CRC_ERROR);
                }
                if token & 31 != 5 {
                    return self.cleanup(WRITE_REJECTED);
                }
                break;
            }
            left -= 1;
            if left == 0 {
                return self.cleanup(RESPONSE_TIMEOUT);
            }
        }
        left = busy_polls;
        loop {
            let busy = self.byte(255);
            if busy == BYTE_ERROR {
                return self.cleanup(TRANSFER_TIMEOUT);
            }
            if busy == 255 {
                break;
            }
            left -= 1;
            if left == 0 {
                return self.cleanup(BUSY_TIMEOUT);
            }
        }
        if !self.release() {
            return self.cleanup(TRANSFER_TIMEOUT);
        }
        let r1 = self.command(13, 0, 0, 1);
        if r1 != 0 {
            return self.response_error(r1);
        }
        let r2 = self.byte(255);
        if r2 == BYTE_ERROR || !self.release() {
            return self.cleanup(TRANSFER_TIMEOUT);
        }
        if r2 != 0 {
            return self.cleanup(WRITE_FAILED);
        }
        OK
    }
    pub fn write_sectors(
        &mut self,
        lba: fix32,
        blocks: u16,
        input: Array<u16>,
        capacity: u16,
        busy_polls: u16,
    ) -> u16 {
        if blocks > (capacity >> 8) {
            return INVALID_BUFFER;
        }
        self.transfer(lba, blocks, input, busy_polls, true)
    }
    /// Consecutive sectors in one CPU-visible destination span. CMD17 is used
    /// for each sector; callers choose the loading batch and cache maintenance.
    pub fn read_sectors(
        &mut self,
        lba: fix32,
        blocks: u16,
        output: Array<u16>,
        capacity: u16,
        token_polls: u16,
    ) -> u16 {
        if blocks > (capacity >> 8) {
            return INVALID_BUFFER;
        }
        self.transfer(lba, blocks, output, token_polls, false)
    }
    fn transfer(
        &mut self,
        mut lba: fix32,
        blocks: u16,
        buffer: Array<u16>,
        polls: u16,
        write: bool,
    ) -> u16 {
        if !self.initialized {
            return NOT_READY;
        }
        let mut offset = 0u16;
        if blocks == 0 {
            return INVALID_BUFFER;
        }
        let capacity = blocks << 8;
        if !self.fits(lba, blocks) {
            return ADDRESS_OVERFLOW;
        }
        let mut left = blocks;
        while left != 0 {
            let error = if write {
                self.write_sector(lba, buffer, capacity, offset, polls)
            } else {
                self.read_sector(lba, buffer, capacity, offset, polls)
            };
            if error != OK {
                return error;
            }
            left -= 1;
            if left != 0 {
                let low = lba.lo_bits() + 1;
                let mut high = lba.hi_bits();
                if low == 0 {
                    high += 1;
                }
                lba = fix32::from_words(low, high);
                offset += 256;
            }
        }
        OK
    }
}
