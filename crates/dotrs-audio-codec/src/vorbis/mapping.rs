//! Xiph.Org Vorbis I 仕様 §4.3 / §9 Mapping Type 0 パケットスペクトル復号パイプラインです。

use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CodecError, CodecErrorKind, CodecResult};
use crate::vorbis::bitreader::{VorbisBitReader, vorbis_ilog};
use crate::vorbis::codebook::VorbisCodebook;
use crate::vorbis::floor0::VorbisFloor0;
use crate::vorbis::floor1::VorbisFloor1;
use crate::vorbis::residue::VorbisResidue;

/// Floor Type 0 / Type 1 の統一列挙型です。
#[derive(Clone, Debug)]
pub enum VorbisFloor {
    Floor0(VorbisFloor0),
    Floor1(VorbisFloor1),
}

/// Mapping Type 0 のチャネル結合ステップ（magnitude / angle）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VorbisCouplingStep {
    pub magnitude: u8,
    pub angle: u8,
}

/// Vorbis I モード定義です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VorbisMode {
    pub blockflag: bool,
    pub mapping: u8,
}

/// Vorbis I Mapping Type 0 構成です。
#[derive(Clone, Debug)]
pub struct VorbisMapping {
    submaps: u8,
    coupling_steps: Vec<VorbisCouplingStep>,
    mux: Vec<u8>,
    submap_floor: Vec<u8>,
    submap_residue: Vec<u8>,
}

/// パケット復号時にヒープ再確保を避けるための再利用スクラッチ領域です。
pub struct VorbisDecodeScratch {
    pub floor_bufs: Vec<Vec<f32>>,
    pub residue_bufs: Vec<Vec<f32>>,
    pub floor_unused: Vec<bool>,
    pub no_residue: Vec<bool>,
    pub floor1_db: Vec<u8>,
    pub classifications: Vec<u8>,
    pub interleaved: Vec<f32>,
    pub submap_channels: Vec<usize>,
}

impl VorbisDecodeScratch {
    /// チャネル数と最大半ブロック長 `blocksize_1 / 2` からスクラッチ領域を初期化します。
    pub fn new(channels: usize, max_half_n: usize) -> Self {
        Self {
            floor_bufs: vec![vec![0.0f32; max_half_n]; channels],
            residue_bufs: vec![vec![0.0f32; max_half_n]; channels],
            floor_unused: vec![false; channels],
            no_residue: vec![false; channels],
            floor1_db: vec![0u8; max_half_n],
            classifications: Vec::new(),
            interleaved: Vec::with_capacity(channels.saturating_mul(max_half_n)),
            submap_channels: Vec::with_capacity(channels),
        }
    }
}

impl VorbisMapping {
    /// Setup パケットの現在ビット位置から Mapping Type 0 構成を解析します。
    pub fn parse(
        br: &mut VorbisBitReader<'_>,
        channels: u8,
        floor_count: usize,
        residue_count: usize,
    ) -> CodecResult<Self> {
        let ch = channels as usize;
        let submaps = if br
            .read_bool()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
        {
            (br.read_bits(4)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                as u8)
                .saturating_add(1)
        } else {
            1
        };

        let mut coupling_steps = Vec::new();
        if br
            .read_bool()
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
        {
            let steps = (br
                .read_bits(8)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                as usize)
                .saturating_add(1);
            let ch_bits = vorbis_ilog((channels as i64).saturating_sub(1));
            coupling_steps.reserve(steps);
            for _ in 0..steps {
                let mag = br
                    .read_bits(ch_bits)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                    as u8;
                let ang = br
                    .read_bits(ch_bits)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                    as u8;
                if mag == ang || mag >= channels || ang >= channels {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "Vorbis Mapping の結合チャネル指定が不正です",
                    ));
                }
                coupling_steps.push(VorbisCouplingStep {
                    magnitude: mag,
                    angle: ang,
                });
            }
        }

        let reserved = br
            .read_bits(2)
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
        if reserved != 0 {
            return Err(CodecError::new(
                CodecErrorKind::CorruptHeader,
                "Vorbis Mapping の予約フィールドが 0 ではありません",
            ));
        }

        let mut mux = vec![0u8; ch];
        if submaps > 1 {
            for slot in &mut mux {
                let m = br
                    .read_bits(4)
                    .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                    as u8;
                if m >= submaps {
                    return Err(CodecError::new(
                        CodecErrorKind::CorruptHeader,
                        "Vorbis Mapping のチャネル mux 番号が範囲外です",
                    ));
                }
                *slot = m;
            }
        }

        let mut submap_floor = Vec::with_capacity(submaps as usize);
        let mut submap_residue = Vec::with_capacity(submaps as usize);
        for _ in 0..(submaps as usize) {
            let _time_config = br
                .read_bits(8)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?;
            let fl = br
                .read_bits(8)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                as u8;
            let rs = br
                .read_bits(8)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::UnexpectedEof))?
                as u8;
            if (fl as usize) >= floor_count {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Vorbis Mapping の floor 番号が範囲外です",
                ));
            }
            if (rs as usize) >= residue_count {
                return Err(CodecError::new(
                    CodecErrorKind::CorruptHeader,
                    "Vorbis Mapping の residue 番号が範囲外です",
                ));
            }
            submap_floor.push(fl);
            submap_residue.push(rs);
        }

        Ok(Self {
            submaps,
            coupling_steps,
            mux,
            submap_floor,
            submap_residue,
        })
    }

    /// サブマップ数を返します。
    pub const fn submaps(&self) -> u8 {
        self.submaps
    }

    /// 結合ステップ一覧を返します。
    pub fn coupling_steps(&self) -> &[VorbisCouplingStep] {
        &self.coupling_steps
    }

    /// Spec §4.3.2〜§4.3.6 に従い Floor 復号・非ゼロ伝播・Residue 復号・逆結合・内積を実行します。
    ///
    /// 結果は `scratch.residue_bufs[c][..half_n]` に格納されます。
    pub fn decode_spectrum(
        &self,
        br: &mut VorbisBitReader<'_>,
        codebooks: &[VorbisCodebook],
        floors: &[VorbisFloor],
        residues: &[VorbisResidue],
        channels: usize,
        half_n: usize,
        is_long: bool,
        scratch: &mut VorbisDecodeScratch,
    ) -> CodecResult<()> {
        // Step 1: 全チャネル Floor 復号
        for c in 0..channels {
            let sub_idx = self.mux.get(c).copied().unwrap_or(0) as usize;
            let floor_idx = self.submap_floor.get(sub_idx).copied().unwrap_or(0) as usize;
            let floor = floors
                .get(floor_idx)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            let Some(floor_buf) = scratch
                .floor_bufs
                .get_mut(c)
                .and_then(|v| v.get_mut(..half_n))
            else {
                return Err(CodecError::from_kind(CodecErrorKind::CorruptData));
            };
            let db_buf = scratch
                .floor1_db
                .get_mut(..half_n)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            let used = match floor {
                VorbisFloor::Floor0(f0) => f0.decode_packet(br, codebooks, is_long, floor_buf)?,
                VorbisFloor::Floor1(f1) => f1.decode_packet(br, codebooks, floor_buf, db_buf)?,
            };
            if let Some(slot) = scratch.floor_unused.get_mut(c) {
                *slot = !used;
            }
            if let Some(slot) = scratch.no_residue.get_mut(c) {
                *slot = !used;
            }
        }

        // Step 2: Non-zero vector propagation（順方向）
        for step in &self.coupling_steps {
            let m_idx = step.magnitude as usize;
            let a_idx = step.angle as usize;
            let m_no = scratch.no_residue.get(m_idx).copied().unwrap_or(true);
            let a_no = scratch.no_residue.get(a_idx).copied().unwrap_or(true);
            if !m_no || !a_no {
                if let Some(s) = scratch.no_residue.get_mut(m_idx) {
                    *s = false;
                }
                if let Some(s) = scratch.no_residue.get_mut(a_idx) {
                    *s = false;
                }
            }
        }

        // Step 3: サブマップ別 Residue 復号
        for sub_idx in 0..(self.submaps as usize) {
            scratch.submap_channels.clear();
            for c in 0..channels {
                if self.mux.get(c).copied().unwrap_or(0) as usize == sub_idx {
                    scratch.submap_channels.push(c);
                }
            }
            if scratch.submap_channels.is_empty() {
                continue;
            }
            let res_idx = self.submap_residue.get(sub_idx).copied().unwrap_or(0) as usize;
            let residue = residues
                .get(res_idx)
                .ok_or_else(|| CodecError::from_kind(CodecErrorKind::CorruptData))?;
            residue.decode_submap(
                br,
                codebooks,
                half_n,
                &scratch.submap_channels,
                &scratch.no_residue,
                &mut scratch.residue_bufs,
                &mut scratch.classifications,
                &mut scratch.interleaved,
            )?;
        }

        // Step 4: Square Polar 逆チャネル結合（逆順、Spec §4.3.5）
        for step in self.coupling_steps.iter().rev() {
            let m_idx = step.magnitude as usize;
            let a_idx = step.angle as usize;
            if m_idx == a_idx || m_idx >= channels || a_idx >= channels {
                continue;
            }
            for j in 0..half_n {
                let m = scratch
                    .residue_bufs
                    .get(m_idx)
                    .and_then(|v| v.get(j))
                    .copied()
                    .unwrap_or(0.0f32);
                let a = scratch
                    .residue_bufs
                    .get(a_idx)
                    .and_then(|v| v.get(j))
                    .copied()
                    .unwrap_or(0.0f32);
                let (new_m, new_a) = if m > 0.0f32 {
                    if a > 0.0f32 { (m, m - a) } else { (m + a, m) }
                } else if a > 0.0f32 {
                    (m, m + a)
                } else {
                    (m - a, m)
                };
                if let Some(dst) = scratch
                    .residue_bufs
                    .get_mut(m_idx)
                    .and_then(|v| v.get_mut(j))
                {
                    *dst = new_m;
                }
                if let Some(dst) = scratch
                    .residue_bufs
                    .get_mut(a_idx)
                    .and_then(|v| v.get_mut(j))
                {
                    *dst = new_a;
                }
            }
        }

        // Step 5: Floor × Residue 内積（本来 floor_unused だったチャネルは全ビン +0.0）
        for c in 0..channels {
            let unused = scratch.floor_unused.get(c).copied().unwrap_or(true);
            let Some(res_vec) = scratch
                .residue_bufs
                .get_mut(c)
                .and_then(|v| v.get_mut(..half_n))
            else {
                continue;
            };
            if unused {
                for slot in res_vec.iter_mut() {
                    *slot = f32::from_bits(0);
                }
            } else if let Some(fl_vec) = scratch.floor_bufs.get(c).and_then(|v| v.get(..half_n)) {
                for (r, &f) in res_vec.iter_mut().zip(fl_vec.iter()) {
                    let prod = *r * f;
                    *r = if prod == 0.0f32 {
                        f32::from_bits(0)
                    } else {
                        prod
                    };
                }
            }
        }

        Ok(())
    }
}
