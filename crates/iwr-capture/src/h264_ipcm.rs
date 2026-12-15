use iwr_protocol::H264_FLAG_KEYFRAME;

use crate::encode::validate_rgba_frame;
use crate::h264_bitstream::{
    build_pps_rbsp, build_sps_rbsp, fill_macroblock_ipcm_420, hash_macroblock,
    write_annex_b_nalu, BitWriter,
};
use crate::RawRgbaFrame;

#[derive(Default)]
pub(crate) struct SoftwareIpcmH264Encoder {
    width: u32,
    height: u32,
    frame_num: u32,
    idr_pic_id: u32,
    mb_hashes: Vec<u64>,
    dirty_mask: Vec<bool>,
}

impl SoftwareIpcmH264Encoder {
    pub(crate) fn reset(&mut self) {
        self.width = 0;
        self.height = 0;
        self.frame_num = 0;
        self.mb_hashes.clear();
        self.dirty_mask.clear();
    }

    pub(crate) fn encode_frame(
        &mut self,
        frame: &RawRgbaFrame,
        force_keyframe: bool,
    ) -> Result<Option<(u8, Vec<u8>)>, String> {
        let _ = validate_rgba_frame(frame)?;
        let even_w = frame.width.saturating_add(frame.width & 1).max(2);
        let even_h = frame.height.saturating_add(frame.height & 1).max(2);
        let mb_w = even_w.div_ceil(16);
        let mb_h = even_h.div_ceil(16);
        let total_mbs = (mb_w as usize) * (mb_h as usize);
        let is_keyframe =
            force_keyframe || frame.width != self.width || frame.height != self.height;

        self.mb_hashes.resize(total_mbs, 0);
        self.dirty_mask.resize(total_mbs, false);
        let mut dirty_count = 0usize;
        for my in 0..mb_h {
            for mx in 0..mb_w {
                let idx = (my as usize) * (mb_w as usize) + (mx as usize);
                let h = hash_macroblock(frame, mx, my);
                if is_keyframe || self.mb_hashes[idx] != h {
                    self.mb_hashes[idx] = h;
                    self.dirty_mask[idx] = true;
                    dirty_count += 1;
                } else {
                    self.dirty_mask[idx] = false;
                }
            }
        }

        let mut pcm = [0u8; 384];
        if is_keyframe {
            self.width = frame.width;
            self.height = frame.height;
            self.frame_num = 0;
            self.idr_pic_id = (self.idr_pic_id + 1) & 0x7fff;

            let sps = build_sps_rbsp(frame.width, frame.height);
            let pps = build_pps_rbsp();
            let mut slice_bw = BitWriter::with_capacity(total_mbs * 386 + 32);
            slice_bw.write_ue(0); // first_mb_in_slice
            slice_bw.write_ue(7); // slice_type = I (all I)
            slice_bw.write_ue(0); // pic_parameter_set_id
            slice_bw.write_bits(0, 4); // frame_num = 0
            slice_bw.write_ue(self.idr_pic_id);
            slice_bw.write_bit(0); // no_output_of_prior_pics_flag
            slice_bw.write_bit(0); // long_term_reference_flag
            slice_bw.write_se(0); // slice_qp_delta
            slice_bw.write_ue(1); // disable_deblocking_filter_idc = 1
            for my in 0..mb_h {
                for mx in 0..mb_w {
                    slice_bw.write_ue(25); // I_PCM in I-slice
                    fill_macroblock_ipcm_420(frame, mx, my, &mut pcm);
                    slice_bw.write_aligned_bytes(&pcm);
                }
            }
            let slice_rbsp = slice_bw.finish_rbsp();
            let mut annex_b = Vec::with_capacity(sps.len() + pps.len() + slice_rbsp.len() + 64);
            write_annex_b_nalu(&mut annex_b, 0x67, &sps);
            write_annex_b_nalu(&mut annex_b, 0x68, &pps);
            write_annex_b_nalu(&mut annex_b, 0x65, &slice_rbsp);
            return Ok(Some((H264_FLAG_KEYFRAME, annex_b)));
        }

        if dirty_count == 0 {
            return Ok(None);
        }

        self.frame_num = (self.frame_num + 1) & 0x0f;
        let mut slice_bw = BitWriter::with_capacity(dirty_count * 388 + 32);
        slice_bw.write_ue(0); // first_mb_in_slice
        slice_bw.write_ue(5); // slice_type = P (all P)
        slice_bw.write_ue(0); // pic_parameter_set_id
        slice_bw.write_bits(self.frame_num, 4);
        slice_bw.write_bit(0); // num_ref_idx_active_override_flag
        slice_bw.write_bit(0); // ref_pic_list_modification_flag_l0
        slice_bw.write_bit(0); // adaptive_ref_pic_marking_mode_flag
        slice_bw.write_se(0); // slice_qp_delta
        slice_bw.write_ue(1); // disable_deblocking_filter_idc = 1

        let mut skip_run = 0u32;
        for my in 0..mb_h {
            for mx in 0..mb_w {
                let idx = (my as usize) * (mb_w as usize) + (mx as usize);
                if !self.dirty_mask[idx] {
                    skip_run += 1;
                } else {
                    slice_bw.write_ue(skip_run);
                    skip_run = 0;
                    slice_bw.write_ue(30); // I_PCM in P-slice (5 + 25)
                    fill_macroblock_ipcm_420(frame, mx, my, &mut pcm);
                    slice_bw.write_aligned_bytes(&pcm);
                }
            }
        }
        if skip_run > 0 {
            slice_bw.write_ue(skip_run);
        }
        let slice_rbsp = slice_bw.finish_rbsp();
        let mut annex_b = Vec::with_capacity(slice_rbsp.len() + 32);
        write_annex_b_nalu(&mut annex_b, 0x41, &slice_rbsp);
        Ok(Some((0, annex_b)))
    }
}
