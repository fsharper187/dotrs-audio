//! Xiph.Org Vorbis I 仕様 §8 Residue Type 0 / 1 / 2 マルチパス VQ 復号です。

use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::vorbis::bitreader::VorbisBitReader;
use crate::vorbis::codebook::{VorbisCodebook, VorbisLookupType};

/// Vorbis I Residue 符号化タイプです。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VorbisResidueType {
    /// Type 0（ストライド配置インタリーブ VQ）。
    Type0,
    /// Type 1（連続配置 VQ）。
    Type1,
    /// Type 2（複数チャネルインターリーブ単一ベクトル VQ）。
    Type2,
}

/// Vorbis I Residue 構成です。
#[derive(Clone, Debug)]
pub struct VorbisResidue {
    residue_type: VorbisResidueType,
    begin: u32,
    end: u32,
    partition_size: u32,
    classifications: u8,
    classbook: u8,
    class_words: u8,
    cascade: Vec<u8>,
    books: Vec<[i16; 8]>,
}

impl VorbisResidue {
    /// Setup パケットの現在ビット位置から Residue 構成を解析します。
    pub fn parse(
        br: &mut VorbisBitReader<'_>,
        residue_type_raw: u16,
        codebooks: &[VorbisCodebook],
    ) -> CodecResult<Self> {
        let residue_type = match residue_type_raw {
            0 => VorbisResidueType::Type0,
            1 => VorbisResidueType::Type1,
            2 => VorbisResidueType::Type2,
            _ => {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Vorbis Residue タイプが未対応です（0..=2 以外は不正）",
                ));
            }
        };

        let begin = br
            .read_bits(24)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        let end = br
            .read_bits(24)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        let partition_size = br
            .read_bits(24)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            .saturating_add(1);
        let classifications = (br
            .read_bits(6)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as u8)
            .saturating_add(1);
        let classbook = br
            .read_bits(8)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
            as u8;

        let Some(cb) = codebooks.get(classbook as usize) else {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Residue の classbook 番号が範囲外です",
            ));
        };
        let class_words = cb.dimensions() as u8;
        if class_words == 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Residue の classbook 次元数が 0 です",
            ));
        }

        let mut cascade = Vec::with_capacity(classifications as usize);
        for _ in 0..(classifications as usize) {
            let low_bits = br
                .read_bits(3)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                as u8;
            let bitflag = br
                .read_bool()
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            let high_bits = if bitflag {
                br.read_bits(5)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                    as u8
            } else {
                0
            };
            cascade.push((high_bits << 3) | low_bits);
        }

        let mut books = Vec::with_capacity(classifications as usize);
        for &casc in &cascade {
            let mut stage_books = [-1i16; 8];
            for (stage, slot) in stage_books.iter_mut().enumerate() {
                if (casc & (1u8 << stage)) != 0 {
                    let book_idx = br
                        .read_bits(8)
                        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                        as u8;
                    let Some(vcb) = codebooks.get(book_idx as usize) else {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptHeader,
                            "Vorbis Residue の VQ コードブック番号が範囲外です",
                        ));
                    };
                    if vcb.lookup_type() == VorbisLookupType::None || vcb.dimensions() == 0 {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptHeader,
                            "Vorbis Residue は VQ 対応コードブックが必要です",
                        ));
                    }
                    if partition_size % (vcb.dimensions() as u32) != 0 {
                        return Err(CodecError::new(
                            CodecErrorKind::CorruptHeader,
                            "Vorbis Residue の partition_size がコードブック次元数の倍数ではありません",
                        ));
                    }
                    *slot = book_idx as i16;
                }
            }
            books.push(stage_books);
        }

        Ok(Self {
            residue_type,
            begin,
            end,
            partition_size,
            classifications,
            classbook,
            class_words,
            cascade,
            books,
        })
    }

    /// テスト・検証用に直接パラメータから Residue 構成を構築します。
    pub fn from_params_for_test(
        residue_type: VorbisResidueType,
        begin: u32,
        end: u32,
        partition_size: u32,
        classifications: u8,
        classbook: u8,
        class_words: u8,
        cascade: Vec<u8>,
        books: Vec<[i16; 8]>,
    ) -> CodecResult<Self> {
        if partition_size == 0 || classifications == 0 || class_words == 0 {
            return Err(CodecError::from_kind(CodecErrorKind::InvalidParameter));
        }
        Ok(Self {
            residue_type,
            begin,
            end,
            partition_size,
            classifications,
            classbook,
            class_words,
            cascade,
            books,
        })
    }

    /// Residue 種別を返します。
    pub const fn residue_type(&self) -> VorbisResidueType {
        self.residue_type
    }

    /// テスト等での `classbook` 参照ヘルパーです。
    pub const fn classbook(&self) -> u8 {
        self.classbook
    }

    /// サブマップに属するチャネル群の Residue ベクトルを復号します（Spec §8.6.2）。
    ///
    /// パケット途中でビット終端へ到達した場合はエラーにせず、累積済みの値を保持して `Ok(())` を返します。
    pub fn decode_submap(
        &self,
        br: &mut VorbisBitReader<'_>,
        codebooks: &[VorbisCodebook],
        half_n: usize,
        channel_indices: &[usize],
        do_not_decode: &[bool],
        residue_bufs: &mut [Vec<f32>],
        classifications_scratch: &mut Vec<u8>,
        interleaved_scratch: &mut Vec<f32>,
    ) -> CodecResult<()> {
        let ch = channel_indices.len();
        if ch == 0 || half_n == 0 {
            return Ok(());
        }

        // 対象チャネルをゼロクリア
        for &ch_idx in channel_indices {
            if let Some(buf) = residue_bufs.get_mut(ch_idx) {
                for slot in buf.iter_mut().take(half_n) {
                    *slot = 0.0f32;
                }
            }
        }

        let any_active = channel_indices
            .iter()
            .any(|&ch_idx| !do_not_decode.get(ch_idx).copied().unwrap_or(true));
        if !any_active {
            return Ok(());
        }

        let part_size = self.partition_size as usize;
        let class_words = self.class_words as usize;
        let class_count = self.classifications as u32;
        if part_size == 0 || class_words == 0 || class_count == 0 {
            return Err(CodecError::from_kind(CodecErrorKind::CorruptHeader));
        }

        let classbook = codebooks
            .get(self.classbook as usize)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;

        match self.residue_type {
            VorbisResidueType::Type0 | VorbisResidueType::Type1 => {
                let actual_begin = (self.begin as usize).min(half_n);
                let actual_end = (self.end as usize).min(half_n);
                if actual_begin >= actual_end {
                    return Ok(());
                }
                let n_to_read = actual_end.saturating_sub(actual_begin);
                let part_count = n_to_read / part_size;
                if part_count == 0 {
                    return Ok(());
                }

                let active_chs: Vec<usize> = channel_indices
                    .iter()
                    .copied()
                    .filter(|&c| !do_not_decode.get(c).copied().unwrap_or(true))
                    .collect();
                let active_len = active_chs.len();
                let total_cls = active_len.saturating_mul(part_count);
                classifications_scratch.clear();
                classifications_scratch.resize(total_cls, 0);

                let is_type0 = self.residue_type == VorbisResidueType::Type0;
                let mut vq_tmp: Vec<f32> = Vec::new();

                'outer_01: for pass in 0..8usize {
                    let mut p_idx = 0usize;
                    while p_idx < part_count {
                        if pass == 0 {
                            for (j, _) in active_chs.iter().enumerate() {
                                let Some(mut temp) = classbook.decode_scalar_or_eof(br)? else {
                                    break 'outer_01;
                                };
                                let mut w = class_words;
                                while w > 0 {
                                    w = w.saturating_sub(1);
                                    let slot_p = p_idx.saturating_add(w);
                                    if slot_p < part_count {
                                        let idx =
                                            j.saturating_mul(part_count).saturating_add(slot_p);
                                        if let Some(dst) = classifications_scratch.get_mut(idx) {
                                            *dst = (temp % class_count) as u8;
                                        }
                                    }
                                    temp /= class_count;
                                }
                            }
                        }

                        let mut w = 0usize;
                        while w < class_words && p_idx < part_count {
                            for (j, &ch_idx) in active_chs.iter().enumerate() {
                                let cls_idx = j.saturating_mul(part_count).saturating_add(p_idx);
                                let vq_class =
                                    classifications_scratch.get(cls_idx).copied().unwrap_or(0)
                                        as usize;
                                let book_id = self
                                    .books
                                    .get(vq_class)
                                    .and_then(|arr| arr.get(pass))
                                    .copied()
                                    .unwrap_or(-1);
                                if book_id < 0 {
                                    continue;
                                }
                                let vcb = codebooks.get(book_id as usize).ok_or_else(|| {
                                    CodecError::from_kind(CodecErrorKind::CorruptData)
                                })?;
                                let dim = vcb.dimensions() as usize;
                                let offset =
                                    actual_begin.saturating_add(p_idx.saturating_mul(part_size));
                                let Some(target_vec) = residue_bufs.get_mut(ch_idx) else {
                                    continue;
                                };
                                if !is_type0 {
                                    let mut i = 0usize;
                                    while i < part_size {
                                        let Some(sym) = vcb.decode_scalar_or_eof(br)? else {
                                            break 'outer_01;
                                        };
                                        let dst_start = offset.saturating_add(i);
                                        let dst_end = dst_start.saturating_add(dim);
                                        let Some(dst_slice) =
                                            target_vec.get_mut(dst_start..dst_end)
                                        else {
                                            return Err(CodecError::from_kind(
                                                CodecErrorKind::CorruptData,
                                            ));
                                        };
                                        vcb.decode_vq_add(sym, dst_slice)?;
                                        i = i.saturating_add(dim);
                                    }
                                } else {
                                    let step = part_size / dim;
                                    if vq_tmp.len() < dim {
                                        vq_tmp.resize(dim, 0.0f32);
                                    }
                                    for i in 0..step {
                                        let Some(sym) = vcb.decode_scalar_or_eof(br)? else {
                                            break 'outer_01;
                                        };
                                        let Some(tmp_slice) = vq_tmp.get_mut(..dim) else {
                                            break 'outer_01;
                                        };
                                        vcb.lookup_vq(sym, tmp_slice)?;
                                        for (d_idx, &val) in tmp_slice.iter().enumerate() {
                                            let dst_pos = offset
                                                .saturating_add(i)
                                                .saturating_add(d_idx.saturating_mul(step));
                                            if let Some(dst) = target_vec.get_mut(dst_pos) {
                                                *dst += val;
                                            }
                                        }
                                    }
                                }
                            }
                            w = w.saturating_add(1);
                            p_idx = p_idx.saturating_add(1);
                        }
                    }
                }
            }
            VorbisResidueType::Type2 => {
                let total_len = ch
                    .checked_mul(half_n)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
                let actual_begin = (self.begin as usize).min(total_len);
                let actual_end = (self.end as usize).min(total_len);
                if actual_begin >= actual_end {
                    return Ok(());
                }
                let n_to_read = actual_end.saturating_sub(actual_begin);
                let part_count = n_to_read / part_size;
                if part_count == 0 {
                    return Ok(());
                }

                interleaved_scratch.clear();
                interleaved_scratch.resize(total_len, 0.0f32);
                classifications_scratch.clear();
                classifications_scratch.resize(part_count, 0);

                'outer_2: for pass in 0..8usize {
                    let mut p_idx = 0usize;
                    while p_idx < part_count {
                        if pass == 0 {
                            let Some(mut temp) = classbook.decode_scalar_or_eof(br)? else {
                                break 'outer_2;
                            };
                            let mut w = class_words;
                            while w > 0 {
                                w = w.saturating_sub(1);
                                let slot_p = p_idx.saturating_add(w);
                                if slot_p < part_count
                                    && let Some(dst) = classifications_scratch.get_mut(slot_p)
                                {
                                    *dst = (temp % class_count) as u8;
                                }
                                temp /= class_count;
                            }
                        }

                        let mut w = 0usize;
                        while w < class_words && p_idx < part_count {
                            let vq_class =
                                classifications_scratch.get(p_idx).copied().unwrap_or(0) as usize;
                            let book_id = self
                                .books
                                .get(vq_class)
                                .and_then(|arr| arr.get(pass))
                                .copied()
                                .unwrap_or(-1);
                            if book_id >= 0 {
                                let vcb = codebooks.get(book_id as usize).ok_or_else(|| {
                                    CodecError::from_kind(CodecErrorKind::CorruptData)
                                })?;
                                let dim = vcb.dimensions() as usize;
                                let offset =
                                    actual_begin.saturating_add(p_idx.saturating_mul(part_size));
                                let mut i = 0usize;
                                while i < part_size {
                                    let Some(sym) = vcb.decode_scalar_or_eof(br)? else {
                                        break 'outer_2;
                                    };
                                    let dst_start = offset.saturating_add(i);
                                    let dst_end = dst_start.saturating_add(dim);
                                    let Some(dst_slice) =
                                        interleaved_scratch.get_mut(dst_start..dst_end)
                                    else {
                                        return Err(CodecError::from_kind(
                                            CodecErrorKind::CorruptData,
                                        ));
                                    };
                                    vcb.decode_vq_add(sym, dst_slice)?;
                                    i = i.saturating_add(dim);
                                }
                            }
                            w = w.saturating_add(1);
                            p_idx = p_idx.saturating_add(1);
                        }
                    }
                }

                // 途中 EOF 時も含めて常にデインターリーブを実行
                for i in 0..half_n {
                    let row = i.saturating_mul(ch);
                    for (c_pos, &ch_idx) in channel_indices.iter().enumerate() {
                        if let (Some(&val), Some(dst_buf)) = (
                            interleaved_scratch.get(row.saturating_add(c_pos)),
                            residue_bufs.get_mut(ch_idx),
                        ) && let Some(dst) = dst_buf.get_mut(i)
                        {
                            *dst = val;
                        }
                    }
                }
            }
        }

        Ok(())
    }

    /// 内部の `cascade` 定義を返します。
    pub fn cascade(&self) -> &[u8] {
        &self.cascade
    }

    /// 内部のステージ別コードブック配列を返します。
    pub fn books(&self) -> &[[i16; 8]] {
        &self.books
    }
}
