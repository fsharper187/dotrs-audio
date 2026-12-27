//! MPEG-1（17/32B）および MPEG-2 / 2.5 LSF（9/17B）サイド情報とスケールファクタ復号です。

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::mp3::bitreader::Mp3BitReader;
use crate::mp3::header::Mp3FrameHeader;
use crate::mp3::tables::{NR_OF_SFB_BLOCK, SLEN1_MPEG1, SLEN2_MPEG1};

/// 1 グラニュール × 1 チャンネル分のサイド情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GranuleInfo {
    pub part2_3_length: u16,
    pub big_values: u16,
    pub global_gain: u8,
    pub scalefac_compress: u16,
    pub window_switching_flag: bool,
    pub block_type: u8,
    pub mixed_block_flag: bool,
    pub table_select: [u8; 3],
    pub subblock_gain: [u8; 3],
    pub region0_count: u8,
    pub region1_count: u8,
    pub preflag: bool,
    pub scalefac_scale: bool,
    pub count1table_select: bool,
}

impl Default for GranuleInfo {
    fn default() -> Self {
        Self::zeroed()
    }
}

impl GranuleInfo {
    /// ゼロ初期化されたグラニュール情報を返します。
    pub const fn zeroed() -> Self {
        Self {
            part2_3_length: 0,
            big_values: 0,
            global_gain: 0,
            scalefac_compress: 0,
            window_switching_flag: false,
            block_type: 0,
            mixed_block_flag: false,
            table_select: [0; 3],
            subblock_gain: [0; 3],
            region0_count: 0,
            region1_count: 0,
            preflag: false,
            scalefac_scale: false,
            count1table_select: false,
        }
    }
}

/// 1 フレーム分のサイド情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mp3SideInfo {
    pub main_data_begin: u16,
    pub scfsi: [[bool; 4]; 2],
    pub granules: [[GranuleInfo; 2]; 2],
}

impl Mp3SideInfo {
    /// 指定グラニュール／チャンネル情報のコピーを返します。
    pub fn granule(&self, gr: usize, ch: usize) -> Option<&GranuleInfo> {
        self.granules.get(gr).and_then(|row| row.get(ch))
    }
}

/// 復号済みスケールファクタ（および LSF Intensity Stereo 不正位置マーカー）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScaleFactors {
    pub long: [u8; 22],
    pub short: [[u8; 3]; 13],
    pub illegal_is_long: [u8; 22],
    pub illegal_is_short: [[u8; 3]; 13],
    pub is_scale: bool,
    pub implicit_preflag: bool,
}

impl Default for ScaleFactors {
    fn default() -> Self {
        Self::zeroed()
    }
}

impl ScaleFactors {
    /// ゼロ初期化されたスケールファクタ構造体を返します。
    pub const fn zeroed() -> Self {
        Self {
            long: [0; 22],
            short: [[0; 3]; 13],
            illegal_is_long: [0xFF; 22],
            illegal_is_short: [[0xFF; 3]; 13],
            is_scale: false,
            implicit_preflag: false,
        }
    }

    /// 内容をリセットします（MPEG-1 `scfsi` 共有時は Long を維持したい場合に注意）。
    pub fn clear_all(&mut self) {
        self.long = [0; 22];
        self.short = [[0; 3]; 13];
        self.illegal_is_long = [0xFF; 22];
        self.illegal_is_short = [[0xFF; 3]; 13];
        self.is_scale = false;
        self.implicit_preflag = false;
    }
}

fn read_granule_info(br: &mut Mp3BitReader<'_>, is_lsf: bool) -> CodecResult<GranuleInfo> {
    let mut gr = GranuleInfo::zeroed();
    gr.part2_3_length =
        br.read_bits(12)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))? as u16;
    let big_values =
        br.read_bits(9)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))? as u16;
    if big_values > 288 {
        return Err(CodecError::new(
            CodecErrorKind::CorruptData,
            "MP3 big_values が仕様上限 288 を超過しました",
        ));
    }
    gr.big_values = big_values;
    gr.global_gain =
        br.read_bits(8)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))? as u8;
    gr.scalefac_compress =
        br.read_bits(if is_lsf { 9 } else { 4 })
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))? as u16;
    gr.window_switching_flag = br
        .read_bit()
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
        != 0;

    if gr.window_switching_flag {
        let block_type = br
            .read_bits(2)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
            as u8;
        if block_type == 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptData,
                "MP3 window_switching_flag=1 で block_type=0 は禁止されています",
            ));
        }
        gr.block_type = block_type;
        gr.mixed_block_flag = br
            .read_bit()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
            != 0;
        for dst in gr.table_select.iter_mut().take(2) {
            *dst = br
                .read_bits(5)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
                as u8;
        }
        for dst in gr.subblock_gain.iter_mut() {
            *dst = br
                .read_bits(3)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
                as u8;
        }
        gr.region0_count = if block_type == 2 && !gr.mixed_block_flag {
            8
        } else {
            7
        };
        gr.region1_count = 20u8.saturating_sub(gr.region0_count);
    } else {
        gr.block_type = 0;
        gr.mixed_block_flag = false;
        for dst in gr.table_select.iter_mut() {
            *dst = br
                .read_bits(5)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
                as u8;
        }
        gr.region0_count = br
            .read_bits(4)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
            as u8;
        gr.region1_count = br
            .read_bits(3)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
            as u8;
    }

    if !is_lsf {
        gr.preflag = br
            .read_bit()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
            != 0;
    }
    gr.scalefac_scale = br
        .read_bit()
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
        != 0;
    gr.count1table_select = br
        .read_bit()
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
        != 0;
    Ok(gr)
}

/// サイド情報バイト列を解析します。
pub fn parse_side_info(header: &Mp3FrameHeader, bytes: &[u8]) -> CodecResult<Mp3SideInfo> {
    let expected = header.side_info_bytes();
    let Some(slice) = bytes.get(..expected) else {
        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
    };
    let mut br = Mp3BitReader::new(slice);
    let is_lsf = header.version.is_lsf();
    let channels = header.channels() as usize;
    let granules = header.version.granules_per_frame();

    let mut info = Mp3SideInfo {
        main_data_begin: br
            .read_bits(header.version.main_data_begin_bits())
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
            as u16,
        scfsi: [[false; 4]; 2],
        granules: [[GranuleInfo::zeroed(); 2]; 2],
    };

    let private_bits = match (is_lsf, channels) {
        (false, 1) => 5,
        (false, _) => 3,
        (true, 1) => 1,
        (true, _) => 2,
    };
    let _ = br.read_bits(private_bits);

    if !is_lsf {
        for ch_row in info.scfsi.iter_mut().take(channels) {
            for flag in ch_row.iter_mut() {
                *flag = br
                    .read_bit()
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptHeader))?
                    != 0;
            }
        }
    }

    for gr_row in info.granules.iter_mut().take(granules) {
        for slot in gr_row.iter_mut().take(channels) {
            *slot = read_granule_info(&mut br, is_lsf)?;
        }
    }

    Ok(info)
}

/// MPEG-1 スケールファクタを復号し、消費ビット数（`part2_length`）を返します。
pub fn decode_scalefactors_mpeg1(
    br: &mut Mp3BitReader<'_>,
    gr: &GranuleInfo,
    scfsi: &[bool; 4],
    granule_idx: usize,
    end_bit: usize,
    sf: &mut ScaleFactors,
) -> usize {
    let start_bit = br.bit_pos();
    let idx = (gr.scalefac_compress as usize) & 0x0F;
    let slen1 = *SLEN1_MPEG1.get(idx).unwrap_or(&0) as usize;
    let slen2 = *SLEN2_MPEG1.get(idx).unwrap_or(&0) as usize;
    sf.implicit_preflag = false;
    sf.is_scale = false;

    if gr.block_type == 2 {
        sf.short = [[0; 3]; 13];
        if gr.mixed_block_flag {
            for sfb in 0..8usize {
                if let Some(dst) = sf.long.get_mut(sfb) {
                    *dst = br.read_bits_clamped(slen1, end_bit) as u8;
                }
            }
            for sfb in 3..6usize {
                if let Some(row) = sf.short.get_mut(sfb) {
                    for dst in row.iter_mut() {
                        *dst = br.read_bits_clamped(slen1, end_bit) as u8;
                    }
                }
            }
        } else {
            for sfb in 0..6usize {
                if let Some(row) = sf.short.get_mut(sfb) {
                    for dst in row.iter_mut() {
                        *dst = br.read_bits_clamped(slen1, end_bit) as u8;
                    }
                }
            }
        }
        for sfb in 6..12usize {
            if let Some(row) = sf.short.get_mut(sfb) {
                for dst in row.iter_mut() {
                    *dst = br.read_bits_clamped(slen2, end_bit) as u8;
                }
            }
        }
    } else {
        let [sc0, sc1, sc2, sc3] = *scfsi;
        let groups: [(usize, usize, bool, usize); 4] = [
            (0, 6, sc0, slen1),
            (6, 11, sc1, slen1),
            (11, 16, sc2, slen2),
            (16, 21, sc3, slen2),
        ];
        for (from, to, shared, width) in groups {
            if granule_idx == 0 || !shared {
                for sfb in from..to {
                    if let Some(dst) = sf.long.get_mut(sfb) {
                        *dst = br.read_bits_clamped(width, end_bit) as u8;
                    }
                }
            }
        }
        if let Some(last) = sf.long.get_mut(21) {
            *last = 0;
        }
    }

    br.bit_pos().saturating_sub(start_bit)
}

/// ISO/IEC 13818-3 §2.4.3.2 の LSF（MPEG-2 / 2.5）スケールファクタを復号します。
pub fn decode_scalefactors_lsf(
    br: &mut Mp3BitReader<'_>,
    gr: &GranuleInfo,
    is_intensity_right: bool,
    end_bit: usize,
    sf: &mut ScaleFactors,
) -> usize {
    let start_bit = br.bit_pos();
    sf.clear_all();

    let sfc = (gr.scalefac_compress as u32) & 0x1FF;
    let block_kind = if gr.block_type != 2 {
        0usize
    } else if !gr.mixed_block_flag {
        1usize
    } else {
        2usize
    };

    let (row_idx, slen, preflag, is_scale) = if !is_intensity_right {
        if sfc < 400 {
            let hi = sfc >> 4;
            let lo = sfc & 0x0F;
            (
                0usize,
                [
                    (hi / 5) as usize,
                    (hi % 5) as usize,
                    (lo >> 2) as usize,
                    (lo & 3) as usize,
                ],
                false,
                false,
            )
        } else if sfc < 500 {
            let t = sfc - 400;
            let hi = t >> 2;
            (
                1usize,
                [(hi / 5) as usize, (hi % 5) as usize, (t & 3) as usize, 0],
                false,
                false,
            )
        } else {
            let t = sfc - 500;
            (
                2usize,
                [(t / 3) as usize, (t % 3) as usize, 0, 0],
                true,
                false,
            )
        }
    } else {
        let r = sfc >> 1;
        let is_sc = (sfc & 1) != 0;
        if r < 180 {
            let rem = r % 36;
            (
                3usize,
                [(r / 36) as usize, (rem / 6) as usize, (rem % 6) as usize, 0],
                false,
                is_sc,
            )
        } else if r < 244 {
            let t = r - 180;
            (
                4usize,
                [
                    ((t >> 4) & 3) as usize,
                    ((t >> 2) & 3) as usize,
                    (t & 3) as usize,
                    0,
                ],
                false,
                is_sc,
            )
        } else {
            let t = r - 244;
            (
                5usize,
                [(t / 3) as usize, (t % 3) as usize, 0, 0],
                false,
                is_sc,
            )
        }
    };

    sf.implicit_preflag = preflag;
    sf.is_scale = is_scale;

    let part_counts = NR_OF_SFB_BLOCK
        .get(row_idx)
        .and_then(|r| r.get(block_kind))
        .copied()
        .unwrap_or([0; 4]);

    let mut raw_vals = [0u8; 39];
    let mut raw_illegal = [0xFFu8; 39];
    let mut out_pos = 0usize;

    for (&count, &width) in part_counts.iter().zip(slen.iter()) {
        let illegal = if is_intensity_right {
            ((1u32 << width.min(7)).saturating_sub(1)) as u8
        } else {
            0xFFu8
        };
        for _ in 0..(count as usize) {
            let v = if width > 0 {
                br.read_bits_clamped(width, end_bit) as u8
            } else {
                0u8
            };
            if let Some(dst) = raw_vals.get_mut(out_pos) {
                *dst = v;
            }
            if let Some(dst) = raw_illegal.get_mut(out_pos) {
                *dst = illegal;
            }
            out_pos = out_pos.saturating_add(1);
        }
    }

    let mut cursor = 0usize;
    if block_kind == 0 {
        for sfb in 0..21usize {
            if let (Some(dst), Some(&v)) = (sf.long.get_mut(sfb), raw_vals.get(cursor)) {
                *dst = v;
            }
            if let (Some(dst), Some(&il)) =
                (sf.illegal_is_long.get_mut(sfb), raw_illegal.get(cursor))
            {
                *dst = il;
            }
            cursor = cursor.saturating_add(1);
        }
    } else if block_kind == 1 {
        for sfb in 0..12usize {
            for win in 0..3usize {
                if let (Some(row), Some(&v)) = (sf.short.get_mut(sfb), raw_vals.get(cursor))
                    && let Some(dst) = row.get_mut(win)
                {
                    *dst = v;
                }
                if let (Some(row), Some(&il)) =
                    (sf.illegal_is_short.get_mut(sfb), raw_illegal.get(cursor))
                    && let Some(dst) = row.get_mut(win)
                {
                    *dst = il;
                }
                cursor = cursor.saturating_add(1);
            }
        }
    } else {
        for sfb in 0..6usize {
            if let (Some(dst), Some(&v)) = (sf.long.get_mut(sfb), raw_vals.get(cursor)) {
                *dst = v;
            }
            if let (Some(dst), Some(&il)) =
                (sf.illegal_is_long.get_mut(sfb), raw_illegal.get(cursor))
            {
                *dst = il;
            }
            cursor = cursor.saturating_add(1);
        }
        for sfb in 3..12usize {
            for win in 0..3usize {
                if let (Some(row), Some(&v)) = (sf.short.get_mut(sfb), raw_vals.get(cursor))
                    && let Some(dst) = row.get_mut(win)
                {
                    *dst = v;
                }
                if let (Some(row), Some(&il)) =
                    (sf.illegal_is_short.get_mut(sfb), raw_illegal.get(cursor))
                    && let Some(dst) = row.get_mut(win)
                {
                    *dst = il;
                }
                cursor = cursor.saturating_add(1);
            }
        }
    }

    br.bit_pos().saturating_sub(start_bit)
}
