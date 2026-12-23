//! Pure table packing shared by the fitted line buffer and composition tests.
pub const TMDS_PRECODE_BITS: u32 = 13;

pub fn tmds_precode(data: u8) -> u32 {
    let ones = data.count_ones();
    let xnor = ones > 4 || (ones == 4 && data & 1 == 0);
    let mut qm = u32::from(data & 1);
    for bit in 1..8 {
        let next = ((qm >> (bit - 1)) ^ u32::from(data >> bit) ^ u32::from(xnor)) & 1;
        qm |= next << bit;
    }
    let count = (qm & 255).count_ones();
    qm |= u32::from(!xnor) << 8;
    if TMDS_PRECODE_BITS == 13 {
        qm |= count << 9;
    }
    qm
}

pub fn table_word(index: usize, linear_table: &[u8; 64]) -> u32 {
    tmds_precode(linear_table[index])
        | (tmds_precode(((index << 2) | (index >> 4)) as u8) << TMDS_PRECODE_BITS)
}

// The auxiliary island reads one header bit and two subpacket bits per pixel.
// Serialize low bits first, with the same BCH recurrence as the dynamic PCM.
pub(crate) fn packet(data: u64, bits: u32) -> u64 {
    let mut check = 0u8;
    for i in 0..bits {
        let feedback = (check ^ (data >> i) as u8) & 1;
        check = (check >> 1) ^ if feedback != 0 { 0x83 } else { 0 };
    }
    data | (u64::from(check) << bits)
}

pub fn bank_words(address: usize, linear_table: &[u8; 64]) -> [u32; 2] {
    let color = if address < 448 {
        let index = address - 416;
        tmds_precode(((index << 3) | (index >> 2)) as u8)
    } else {
        table_word(address - 448, linear_table)
    };
    if address < 480 {
        return [color; 2];
    }
    // One synchronous read before the symbol. First packet bit lives at 511.
    let p = (address + 1) % 32;
    let mut aux = 0;
    // Keep the original two PCM headers in spare bits for bit-identical RAM images.
    for (index, header) in [0x100102, 0x000102].into_iter().enumerate() {
        aux |= ((packet(header, 24) >> p) & 1) << index;
    }
    for (index, (header, payload)) in [
        (0x0d0282, 0x0800_0067),    // AVI: RGB full range (DB3 Q=10), checksum 0x67
        (0x0a0184, 0x0170),         // Audio InfoFrame, two channels
        (0x000001, 0x180014820000), // ACR, N=6144, CTS=33300
    ]
    .into_iter()
    .enumerate()
    {
        aux |= ((packet(header, 24) >> p) & 1) << (index + 2);
        aux |= ((packet(payload, 56) >> (2 * p)) & 3) << (5 + 2 * index);
    }
    let aux = aux as u32;
    [color | (aux << 26), color | ((aux >> 6) << 26)]
}

pub fn initialization(linear_table: &[u8; 64]) -> String {
    (416..512)
        .map(|address| {
            let [a, b] = bank_words(address, linear_table);
            format!("    memory_a[{address}]=32'h{a:08x}; memory_b[{address}]=32'h{b:08x};\n")
        })
        .collect()
}
