use crate::RawRgbaFrame;

pub(crate) struct BitWriter {
    bytes: Vec<u8>,
    cur_byte: u8,
    bit_pos: u8,
}

impl BitWriter {
    pub(crate) fn with_capacity(cap: usize) -> Self {
        Self { bytes: Vec::with_capacity(cap), cur_byte: 0, bit_pos: 0 }
    }

    pub(crate) fn write_bit(&mut self, bit: u8) {
        self.cur_byte |= (bit & 1) << (7 - self.bit_pos);
        self.bit_pos += 1;
        if self.bit_pos == 8 {
            self.bytes.push(self.cur_byte);
            self.cur_byte = 0;
            self.bit_pos = 0;
        }
    }

    pub(crate) fn write_bits(&mut self, val: u32, count: u8) {
        for shift in (0..count).rev() {
            self.write_bit(((val >> shift) & 1) as u8);
        }
    }

    pub(crate) fn write_ue(&mut self, val: u32) {
        let code = u64::from(val) + 1;
        let leading_zeros = (63 - code.leading_zeros()) as u8;
        for _ in 0..leading_zeros {
            self.write_bit(0);
        }
        for shift in (0..=leading_zeros).rev() {
            self.write_bit(((code >> shift) & 1) as u8);
        }
    }

    pub(crate) fn write_se(&mut self, val: i32) {
        let mapped = if val <= 0 {
            val.unsigned_abs().saturating_mul(2)
        } else {
            (val as u32).saturating_mul(2) - 1
        };
        self.write_ue(mapped);
    }

    pub(crate) fn align_zero(&mut self) {
        while self.bit_pos != 0 {
            self.write_bit(0);
        }
    }

    pub(crate) fn write_aligned_bytes(&mut self, slice: &[u8]) {
        self.align_zero();
        self.bytes.extend_from_slice(slice);
    }

    pub(crate) fn finish_rbsp(mut self) -> Vec<u8> {
        self.write_bit(1);
        self.align_zero();
        self.bytes
    }
}

pub(crate) fn write_annex_b_nalu(out: &mut Vec<u8>, nal_header: u8, rbsp: &[u8]) {
    out.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, nal_header]);
    let mut zero_run = 0u8;
    for &b in rbsp {
        if zero_run == 2 && b <= 0x03 {
            out.push(0x03);
            zero_run = 0;
        }
        out.push(b);
        zero_run = if b == 0x00 { zero_run.saturating_add(1) } else { 0 };
    }
}

const fn choose_avc_level_idc(total_mbs: u32) -> u8 {
    match total_mbs {
        0..=1_620 => 30,
        1_621..=3_600 => 31,
        3_601..=8_192 => 40,
        8_193..=22_080 => 50,
        22_081..=36_864 => 51,
        _ => 52,
    }
}

pub(crate) fn build_sps_rbsp(width: u32, height: u32) -> Vec<u8> {
    let even_w = width.saturating_add(width & 1).max(2);
    let even_h = height.saturating_add(height & 1).max(2);
    let mb_w = even_w.div_ceil(16);
    let mb_h = even_h.div_ceil(16);
    let crop_right = (mb_w * 16 - even_w) / 2;
    let crop_bottom = (mb_h * 16 - even_h) / 2;
    let level_idc = choose_avc_level_idc(mb_w.saturating_mul(mb_h));

    let mut bw = BitWriter::with_capacity(32);
    bw.write_bits(66, 8);
    bw.write_bits(0xC0, 8);
    bw.write_bits(u32::from(level_idc), 8);
    bw.write_ue(0);
    bw.write_ue(0);
    bw.write_ue(2);
    bw.write_ue(1);
    bw.write_bit(0);
    bw.write_ue(mb_w - 1);
    bw.write_ue(mb_h - 1);
    bw.write_bit(1);
    bw.write_bit(1);
    if crop_right > 0 || crop_bottom > 0 {
        bw.write_bit(1);
        bw.write_ue(0);
        bw.write_ue(crop_right);
        bw.write_ue(0);
        bw.write_ue(crop_bottom);
    } else {
        bw.write_bit(0);
    }
    bw.write_bit(0);
    bw.finish_rbsp()
}

pub(crate) fn build_pps_rbsp() -> Vec<u8> {
    let mut bw = BitWriter::with_capacity(16);
    for v in [0, 0] {
        bw.write_ue(v);
    }
    bw.write_bit(0);
    bw.write_bit(0);
    for v in [0, 0, 0] {
        bw.write_ue(v);
    }
    bw.write_bit(0);
    bw.write_bits(0, 2);
    for v in [0, 0, 0] {
        bw.write_se(v);
    }
    bw.write_bit(1);
    bw.write_bit(0);
    bw.write_bit(0);
    bw.finish_rbsp()
}

#[inline]
fn sample_rgba_clamped(frame: &RawRgbaFrame, x: u32, y: u32) -> [i32; 3] {
    let cx = x.min(frame.width - 1) as usize;
    let cy = y.min(frame.height - 1) as usize;
    let off = (cy * (frame.width as usize) + cx) * 4;
    [i32::from(frame.rgba[off]), i32::from(frame.rgba[off + 1]), i32::from(frame.rgba[off + 2])]
}

pub(crate) fn fill_macroblock_ipcm_420(
    frame: &RawRgbaFrame,
    mb_x: u32,
    mb_y: u32,
    out: &mut [u8; 384],
) {
    let (base_x, base_y) = (mb_x * 16, mb_y * 16);
    for py in 0..16u32 {
        for px in 0..16u32 {
            let [r, g, b] = sample_rgba_clamped(frame, base_x + px, base_y + py);
            out[(py * 16 + px) as usize] =
                (16 + ((66 * r + 129 * g + 25 * b + 128) >> 8)).clamp(16, 235) as u8;
        }
    }
    for cy in 0..8u32 {
        for cx in 0..8u32 {
            let p00 = sample_rgba_clamped(frame, base_x + cx * 2, base_y + cy * 2);
            let p10 = sample_rgba_clamped(frame, base_x + cx * 2 + 1, base_y + cy * 2);
            let p01 = sample_rgba_clamped(frame, base_x + cx * 2, base_y + cy * 2 + 1);
            let p11 = sample_rgba_clamped(frame, base_x + cx * 2 + 1, base_y + cy * 2 + 1);
            let r = (p00[0] + p10[0] + p01[0] + p11[0] + 2) >> 2;
            let g = (p00[1] + p10[1] + p01[1] + p11[1] + 2) >> 2;
            let b = (p00[2] + p10[2] + p01[2] + p11[2] + 2) >> 2;
            let idx = (cy * 8 + cx) as usize;
            out[256 + idx] = (128 + ((-38 * r - 74 * g + 112 * b + 128) >> 8)).clamp(16, 240) as u8;
            out[320 + idx] = (128 + ((112 * r - 94 * g - 18 * b + 128) >> 8)).clamp(16, 240) as u8;
        }
    }
}

pub(crate) fn hash_macroblock(frame: &RawRgbaFrame, mb_x: u32, mb_y: u32) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let x0 = (mb_x * 16).min(frame.width) as usize;
    let y0 = (mb_y * 16).min(frame.height) as usize;
    let w = ((mb_x * 16 + 16).min(frame.width) as usize).saturating_sub(x0);
    let h = ((mb_y * 16 + 16).min(frame.height) as usize).saturating_sub(y0);
    let stride = (frame.width as usize) * 4;
    let mut hash = FNV_OFFSET;
    for row in 0..h {
        let start = (y0 + row) * stride + x0 * 4;
        for &b in &frame.rgba[start..start + w * 4] {
            hash = (hash ^ u64::from(b)).wrapping_mul(FNV_PRIME);
        }
    }
    hash ^ (hash >> 32)
}
