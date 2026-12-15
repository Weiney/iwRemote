use std::fmt;

pub const MAX_QR_UTF8_BYTES: usize = 295;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub size: usize,
    /// Row-major `size * size` grid (`1` = dark module, `0` = light module).
    pub modules: Vec<u8>,
}

impl QrMatrix {
    pub fn get(&self, row: usize, col: usize) -> bool {
        self.modules[row * self.size + col] != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrError {
    EmptyInput,
    PayloadTooLarge { byte_len: usize, max_bytes: usize },
}

impl fmt::Display for QrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "QR input must not be empty"),
            Self::PayloadTooLarge { byte_len, max_bytes } => {
                write!(
                    f,
                    "QR UTF-8 payload length must be 1..{max_bytes} bytes (got {byte_len})"
                )
            }
        }
    }
}

impl std::error::Error for QrError {}

#[derive(Clone, Copy)]
struct VersionSpec {
    version: usize,
    total_data: usize,
    ec_per_block: usize,
    g1_blocks: usize,
    g1_data: usize,
    g2_blocks: usize,
    g2_data: usize,
}

const VERSION_SPECS_L: [VersionSpec; 11] = [
    VersionSpec { version: 1, total_data: 19, ec_per_block: 7, g1_blocks: 1, g1_data: 19, g2_blocks: 0, g2_data: 0 },
    VersionSpec { version: 2, total_data: 34, ec_per_block: 10, g1_blocks: 1, g1_data: 34, g2_blocks: 0, g2_data: 0 },
    VersionSpec { version: 3, total_data: 55, ec_per_block: 15, g1_blocks: 1, g1_data: 55, g2_blocks: 0, g2_data: 0 },
    VersionSpec { version: 4, total_data: 80, ec_per_block: 20, g1_blocks: 1, g1_data: 80, g2_blocks: 0, g2_data: 0 },
    VersionSpec { version: 5, total_data: 108, ec_per_block: 26, g1_blocks: 1, g1_data: 108, g2_blocks: 0, g2_data: 0 },
    VersionSpec { version: 6, total_data: 136, ec_per_block: 18, g1_blocks: 2, g1_data: 68, g2_blocks: 0, g2_data: 0 },
    VersionSpec { version: 7, total_data: 156, ec_per_block: 20, g1_blocks: 2, g1_data: 78, g2_blocks: 0, g2_data: 0 },
    VersionSpec { version: 8, total_data: 194, ec_per_block: 24, g1_blocks: 2, g1_data: 97, g2_blocks: 0, g2_data: 0 },
    VersionSpec { version: 9, total_data: 232, ec_per_block: 30, g1_blocks: 2, g1_data: 116, g2_blocks: 0, g2_data: 0 },
    VersionSpec { version: 10, total_data: 274, ec_per_block: 18, g1_blocks: 2, g1_data: 68, g2_blocks: 2, g2_data: 69 },
    VersionSpec { version: 11, total_data: 324, ec_per_block: 20, g1_blocks: 4, g1_data: 81, g2_blocks: 0, g2_data: 0 },
];

struct GfTables {
    exp: [u8; 512],
    log: [usize; 256],
}

fn gf_tables() -> GfTables {
    let mut exp = [0u8; 512];
    let mut log = [0usize; 256];
    let mut x = 1usize;
    for i in 0..255 {
        exp[i] = x as u8;
        exp[i + 255] = x as u8;
        log[x] = i;
        x <<= 1;
        if (x & 0x100) != 0 {
            x ^= 0x11d;
        }
    }
    GfTables { exp, log }
}

fn gf_mul(gf: &GfTables, a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        0
    } else {
        gf.exp[gf.log[usize::from(a)] + gf.log[usize::from(b)]]
    }
}

fn generator_poly(gf: &GfTables, degree: usize) -> Vec<u8> {
    let mut poly = vec![1u8];
    for i in 0..degree {
        let mut next = vec![0u8; poly.len() + 1];
        let root = gf.exp[i];
        for (j, &coeff) in poly.iter().enumerate() {
            next[j] ^= coeff;
            next[j + 1] ^= gf_mul(gf, coeff, root);
        }
        poly = next;
    }
    poly[1..].to_vec()
}

fn reed_solomon_remainder(gf: &GfTables, data: &[u8], ec_len: usize) -> Vec<u8> {
    let gen = generator_poly(gf, ec_len);
    let mut rem = vec![0u8; ec_len];
    for &byte in data {
        let factor = byte ^ rem[0];
        rem.copy_within(1.., 0);
        rem[ec_len - 1] = 0;
        if factor != 0 {
            for j in 0..ec_len {
                rem[j] ^= gf_mul(gf, gen[j], factor);
            }
        }
    }
    rem
}

fn select_version(byte_len: usize) -> Result<VersionSpec, QrError> {
    for spec in VERSION_SPECS_L {
        let count_bits = if spec.version <= 9 { 8 } else { 16 };
        if 4 + count_bits + byte_len * 8 <= spec.total_data * 8 {
            return Ok(spec);
        }
    }
    Err(QrError::PayloadTooLarge {
        byte_len,
        max_bytes: MAX_QR_UTF8_BYTES,
    })
}

fn push_bits(bits: &mut Vec<u8>, val: usize, len: usize) {
    for shift in (0..len).rev() {
        bits.push(((val >> shift) & 1) as u8);
    }
}

fn encode_data_codewords(bytes: &[u8], spec: VersionSpec) -> Vec<u8> {
    let capacity_bits = spec.total_data * 8;
    let count_bits = if spec.version <= 9 { 8 } else { 16 };
    let mut bits = Vec::with_capacity(capacity_bits);

    push_bits(&mut bits, 0b0100, 4);
    push_bits(&mut bits, bytes.len(), count_bits);
    for &b in bytes {
        push_bits(&mut bits, usize::from(b), 8);
    }

    let term = 4usize.min(capacity_bits - bits.len());
    push_bits(&mut bits, 0, term);
    let rem = (8 - (bits.len() % 8)) % 8;
    push_bits(&mut bits, 0, rem);

    let mut out = vec![0u8; spec.total_data];
    let used_bytes = bits.len() >> 3;
    for i in 0..used_bytes {
        let mut b = 0u8;
        for k in 0..8 {
            b = (b << 1) | bits[i * 8 + k];
        }
        out[i] = b;
    }
    for (idx, slot) in out.iter_mut().enumerate().skip(used_bytes) {
        *slot = if (idx - used_bytes) % 2 == 0 {
            0xec
        } else {
            0x11
        };
    }
    out
}

fn interleave_codewords(gf: &GfTables, data: &[u8], spec: VersionSpec) -> Vec<u8> {
    let mut data_blocks: Vec<&[u8]> = Vec::with_capacity(spec.g1_blocks + spec.g2_blocks);
    let mut ec_blocks: Vec<Vec<u8>> = Vec::with_capacity(spec.g1_blocks + spec.g2_blocks);
    let mut offset = 0;

    for _ in 0..spec.g1_blocks {
        let block = &data[offset..offset + spec.g1_data];
        offset += spec.g1_data;
        data_blocks.push(block);
        ec_blocks.push(reed_solomon_remainder(gf, block, spec.ec_per_block));
    }
    for _ in 0..spec.g2_blocks {
        let block = &data[offset..offset + spec.g2_data];
        offset += spec.g2_data;
        data_blocks.push(block);
        ec_blocks.push(reed_solomon_remainder(gf, block, spec.ec_per_block));
    }

    let total_blocks = data_blocks.len();
    let mut out = Vec::with_capacity(spec.total_data + total_blocks * spec.ec_per_block);
    let max_data_len = spec.g1_data.max(spec.g2_data);
    for col in 0..max_data_len {
        for blk in &data_blocks {
            if col < blk.len() {
                out.push(blk[col]);
            }
        }
    }
    for col in 0..spec.ec_per_block {
        for ec in &ec_blocks {
            out.push(ec[col]);
        }
    }
    out
}

fn alignment_centers(version: usize, size: usize) -> Vec<usize> {
    if version == 1 {
        Vec::new()
    } else if version <= 6 {
        vec![6, size - 7]
    } else {
        vec![6, (6 + size - 7) / 2, size - 7]
    }
}

fn write_format_info(
    modules: &mut [u8],
    mut reserved: Option<&mut [bool]>,
    size: usize,
    mask: u8,
) {
    let data5 = (0b01u32 << 3) | u32::from(mask);
    let mut rem = data5 << 10;
    for i in (10..=14).rev() {
        if ((rem >> i) & 1) != 0 {
            rem ^= 0x537 << (i - 10);
        }
    }
    let bits = ((data5 << 10) | rem) ^ 0x5412;

    let mut set = |r: usize, c: usize, bit: u8| {
        let idx = r * size + c;
        modules[idx] = bit;
        if let Some(ref mut res) = reserved {
            res[idx] = true;
        }
    };

    for i in 0..=5 {
        set(i, 8, ((bits >> i) & 1) as u8);
    }
    set(7, 8, ((bits >> 6) & 1) as u8);
    set(8, 8, ((bits >> 7) & 1) as u8);
    set(8, 7, ((bits >> 8) & 1) as u8);
    for i in 9..=14 {
        set(8, 14 - i, ((bits >> i) & 1) as u8);
    }

    for i in 0..=7 {
        set(8, size - 1 - i, ((bits >> i) & 1) as u8);
    }
    for i in 8..=14 {
        set(size - 15 + i, 8, ((bits >> i) & 1) as u8);
    }
}

fn write_version_info(modules: &mut [u8], reserved: &mut [bool], size: usize, version: usize) {
    if version < 7 {
        return;
    }
    let v = version as u32;
    let mut rem = v << 12;
    for i in (12..=17).rev() {
        if ((rem >> i) & 1) != 0 {
            rem ^= 0x1f25 << (i - 12);
        }
    }
    let bits = (v << 12) | rem;
    for i in 0..18 {
        let bit = ((bits >> i) & 1) as u8;
        let a = i / 3;
        let b = i % 3;
        let idx1 = (size - 11 + b) * size + a;
        let idx2 = a * size + (size - 11 + b);
        modules[idx1] = bit;
        modules[idx2] = bit;
        reserved[idx1] = true;
        reserved[idx2] = true;
    }
}

fn place_function_patterns(version: usize, size: usize) -> (Vec<u8>, Vec<bool>) {
    let mut modules = vec![0u8; size * size];
    let mut reserved = vec![false; size * size];

    let set_fn = |modules: &mut [u8], reserved: &mut [bool], r: isize, c: isize, dark: bool| {
        if r < 0 || r >= size as isize || c < 0 || c >= size as isize {
            return;
        }
        let idx = (r as usize) * size + (c as usize);
        modules[idx] = u8::from(dark);
        reserved[idx] = true;
    };

    for (r0, c0) in [(0isize, 0isize), (0, size as isize - 7), (size as isize - 7, 0)] {
        for dr in -1..=7isize {
            for dc in -1..=7isize {
                let in_finder = (0..7).contains(&dr) && (0..7).contains(&dc);
                let dark = in_finder && (dr - 3).abs().max((dc - 3).abs()) != 2;
                set_fn(&mut modules, &mut reserved, r0 + dr, c0 + dc, dark);
            }
        }
    }

    for i in 8..(size - 8) {
        set_fn(&mut modules, &mut reserved, 6, i as isize, i % 2 == 0);
        set_fn(&mut modules, &mut reserved, i as isize, 6, i % 2 == 0);
    }

    let centers = alignment_centers(version, size);
    for &cr in &centers {
        for &cc in &centers {
            if (cr == 6 && cc == 6)
                || (cr == 6 && cc == size - 7)
                || (cr == size - 7 && cc == 6)
            {
                continue;
            }
            for dr in -2..=2isize {
                for dc in -2..=2isize {
                    set_fn(
                        &mut modules,
                        &mut reserved,
                        cr as isize + dr,
                        cc as isize + dc,
                        dr.abs().max(dc.abs()) != 1,
                    );
                }
            }
        }
    }

    set_fn(&mut modules, &mut reserved, size as isize - 8, 8, true);
    write_format_info(&mut modules, Some(&mut reserved), size, 0);
    write_version_info(&mut modules, &mut reserved, size, version);

    (modules, reserved)
}

fn place_codewords_zigzag(
    modules: &mut [u8],
    reserved: &[bool],
    size: usize,
    codewords: &[u8],
) {
    let mut bit_idx = 0usize;
    let total_bits = codewords.len() * 8;
    let mut upward = true;
    let mut col = size as isize - 1;

    while col > 0 {
        if col == 6 {
            col = 5;
        }
        for step in 0..size {
            let row = if upward { size - 1 - step } else { step };
            for dx in 0..2isize {
                let c = (col - dx) as usize;
                let idx = row * size + c;
                if !reserved[idx] {
                    let bit = if bit_idx < total_bits {
                        let b = (codewords[bit_idx >> 3] >> (7 - (bit_idx & 7))) & 1;
                        bit_idx += 1;
                        b
                    } else {
                        0
                    };
                    modules[idx] = bit;
                }
            }
        }
        upward = !upward;
        col -= 2;
    }
}

fn mask_bit(mask: u8, r: usize, c: usize) -> bool {
    match mask {
        0 => (r + c).is_multiple_of(2),
        1 => r.is_multiple_of(2),
        2 => c.is_multiple_of(3),
        3 => (r + c).is_multiple_of(3),
        4 => ((r / 2) + (c / 3)).is_multiple_of(2),
        5 => ((r * c) % 2) + ((r * c) % 3) == 0,
        6 => (((r * c) % 2) + ((r * c) % 3)).is_multiple_of(2),
        _ => (((r + c) % 2) + ((r * c) % 3)).is_multiple_of(2),
    }
}

fn compute_penalty(modules: &[u8], size: usize) -> u32 {
    let mut penalty = 0u32;

    for i in 0..size {
        let mut row_run_color = 2u8;
        let mut row_run_len = 0u32;
        let mut col_run_color = 2u8;
        let mut col_run_len = 0u32;
        let mut row_window = 0u16;
        let mut col_window = 0u16;

        for j in 0..size {
            let rv = modules[i * size + j];
            if rv == row_run_color {
                row_run_len += 1;
                if row_run_len == 5 {
                    penalty += 3;
                } else if row_run_len > 5 {
                    penalty += 1;
                }
            } else {
                row_run_color = rv;
                row_run_len = 1;
            }
            row_window = ((row_window << 1) & 0x7ff) | u16::from(rv);
            if j >= 10 && (row_window == 0x05d || row_window == 0x5d0) {
                penalty += 40;
            }

            let cv = modules[j * size + i];
            if cv == col_run_color {
                col_run_len += 1;
                if col_run_len == 5 {
                    penalty += 3;
                } else if col_run_len > 5 {
                    penalty += 1;
                }
            } else {
                col_run_color = cv;
                col_run_len = 1;
            }
            col_window = ((col_window << 1) & 0x7ff) | u16::from(cv);
            if j >= 10 && (col_window == 0x05d || col_window == 0x5d0) {
                penalty += 40;
            }
        }
    }

    for r in 0..(size - 1) {
        for c in 0..(size - 1) {
            let v = modules[r * size + c];
            if v == modules[r * size + c + 1]
                && v == modules[(r + 1) * size + c]
                && v == modules[(r + 1) * size + c + 1]
            {
                penalty += 3;
            }
        }
    }

    let dark: i64 = modules.iter().map(|&m| i64::from(m)).sum();
    let total = (size * size) as i64;
    let k = ((dark * 20 - total * 10).abs() / total) as u32;
    penalty + k * 10
}

pub fn encode_qr(text: &str) -> Result<QrMatrix, QrError> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return Err(QrError::EmptyInput);
    }
    if bytes.len() > MAX_QR_UTF8_BYTES {
        return Err(QrError::PayloadTooLarge {
            byte_len: bytes.len(),
            max_bytes: MAX_QR_UTF8_BYTES,
        });
    }

    let spec = select_version(bytes.len())?;
    let size = 17 + spec.version * 4;
    let gf = gf_tables();
    let data_codewords = encode_data_codewords(bytes, spec);
    let interleaved = interleave_codewords(&gf, &data_codewords, spec);

    let (mut base_modules, reserved) = place_function_patterns(spec.version, size);
    place_codewords_zigzag(&mut base_modules, &reserved, size, &interleaved);

    let mut best_mask = 0u8;
    let mut best_penalty = u32::MAX;
    let mut best_modules = base_modules.clone();

    for mask in 0..8u8 {
        let mut candidate = base_modules.clone();
        for r in 0..size {
            for c in 0..size {
                let idx = r * size + c;
                if !reserved[idx] && mask_bit(mask, r, c) {
                    candidate[idx] ^= 1;
                }
            }
        }
        write_format_info(&mut candidate, None, size, mask);
        let score = compute_penalty(&candidate, size);
        if score < best_penalty {
            best_penalty = score;
            best_mask = mask;
            best_modules = candidate;
        }
    }

    write_format_info(&mut best_modules, None, size, best_mask);
    Ok(QrMatrix {
        size,
        modules: best_modules,
    })
}
