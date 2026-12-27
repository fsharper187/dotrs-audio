//! Ogg Vorbis I コア単体・アルゴリズム数学検証テストです。

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::MathF;
use dotrs_audio::codec::{
    CodecQuota, FLOOR1_INVERSE_DB_TABLE, VorbisBitReader, VorbisCodebook, VorbisFloor0,
    VorbisLookupType, VorbisResidue, VorbisResidueType, floor1_render_line, floor1_render_point,
    lookup1_values, vorbis_float32_unpack, vorbis_ilog,
};

struct TestBitWriter {
    bytes: Vec<u8>,
    cur: u8,
    bits: u8,
}

impl TestBitWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            cur: 0,
            bits: 0,
        }
    }

    fn write_bit(&mut self, bit: u8) {
        if (bit & 1) != 0 {
            self.cur |= 1u8 << self.bits;
        }
        self.bits = self.bits.saturating_add(1);
        if self.bits == 8 {
            self.bytes.push(self.cur);
            self.cur = 0;
            self.bits = 0;
        }
    }

    fn write_bits(&mut self, val: u32, count: u8) {
        for i in 0..count {
            self.write_bit(((val >> i) & 1) as u8);
        }
    }

    fn write_huff(&mut self, code_msb_first: u32, len: u8) {
        let mut i = len;
        while i > 0 {
            i = i.saturating_sub(1);
            self.write_bit(((code_msb_first >> i) & 1) as u8);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.bytes.push(self.cur);
        }
        self.bytes
    }
}

fn float32_pack(val: f32) -> u32 {
    if val == 0.0f32 {
        return 0;
    }
    let sign = if val < 0.0f32 { 1u32 << 31 } else { 0 };
    let abs_v = MathF::abs(val);
    let exp = MathF::ilog_b(abs_v);
    let mut mant = MathF::round(MathF::scale_b(abs_v, 20 - exp)) as u32;
    let mut e = exp + 788 - 20;
    if mant >= (1u32 << 21) {
        mant >>= 1;
        e += 1;
    }
    sign | (((e as u32) & 0x3FF) << 21) | (mant & 0x001F_FFFF)
}

pub fn test_vorbis_bitreader_and_numeric_primitives() -> Result<(), String> {
    // 仕様例: 0xB5 = 0b1011_0101 -> 3b=5, 4b=6, 1b=1
    let mut br = VorbisBitReader::new(&[0xB5u8]);
    if br.read_bits(3) != Some(5) || br.read_bits(4) != Some(6) || br.read_bits(1) != Some(1) {
        return Err(String::from(
            "VorbisBitReader 0xB5 の LSB-first 読み取り不一致",
        ));
    }
    if br.read_bits(0) != Some(0) || br.read_bits_u64(0) != Some(0) {
        return Err(String::from(
            "EOF 時の 0-bit 読み取りが Some(0) を返しません",
        ));
    }
    if !br.is_eof() || br.read_bit().is_some() {
        return Err(String::from("EOF 検知が正しく動作しません"));
    }

    // 境界跨ぎ 32-bit / 64-bit
    let wide = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99];
    let mut br2 = VorbisBitReader::new(&wide);
    if br2.read_bits(4) != Some(0x1) {
        return Err(String::from("4-bit 境界読み取り失敗"));
    }
    let got_u64 = br2.read_bits_u64(63);
    let exp_u64 = (0x8877_6655_4433_2211u64 >> 4) | ((0x99u64 & 0x07) << 60);
    if got_u64 != Some(exp_u64) {
        return Err(format!(
            "63-bit 跨ぎ読み取り不一致: got={got_u64:?} exp=Some(0x{exp_u64:016X})"
        ));
    }

    let ilog_cases: [(i64, u8); 10] = [
        (-5, 0),
        (0, 0),
        (1, 1),
        (2, 2),
        (3, 2),
        (4, 3),
        (7, 3),
        (8, 4),
        (15, 4),
        (16, 5),
    ];
    for (x, exp) in ilog_cases {
        let got = vorbis_ilog(x);
        if got != exp {
            return Err(format!("vorbis_ilog({x}) 不一致: got={got} exp={exp}"));
        }
    }

    let f_zero = vorbis_float32_unpack(0);
    if f_zero.to_bits() != 0 {
        return Err(String::from("float32_unpack(0) が +0.0 ではありません"));
    }
    let f_neg_zero = vorbis_float32_unpack(0x8000_0000);
    if f_neg_zero.to_bits() != 0 {
        return Err(String::from(
            "float32_unpack(-0) が +0.0 に正規化されません",
        ));
    }
    let f_underflow = vorbis_float32_unpack(0x8000_0001);
    if f_underflow.to_bits() != 0 {
        return Err(String::from(
            "float32_unpack アンダーフローが +0.0 ではありません",
        ));
    }
    for &target in &[
        1.0f32,
        -2.5f32,
        0.03125f32,
        123.75f32,
        -0.000_244_140_625f32,
    ] {
        let packed = float32_pack(target);
        let unpacked = vorbis_float32_unpack(packed);
        if MathF::abs(unpacked - target) > 1.0e-5f32 {
            return Err(format!(
                "float32_unpack 往復誤差超過: target={target} unpacked={unpacked}"
            ));
        }
    }

    let l1_cases: [(u32, u16, u32); 7] = [
        (0, 2, 0),
        (10, 0, 0),
        (10, 1, 10),
        (16, 2, 4),
        (15, 2, 3),
        (1000, 3, 10),
        (999, 3, 9),
    ];
    for (entries, dim, exp) in l1_cases {
        let got = lookup1_values(entries, dim);
        if got != exp {
            return Err(format!(
                "lookup1_values({entries}, {dim}) 不一致: got={got} exp={exp}"
            ));
        }
    }
    Ok(())
}

pub fn test_vorbis_codebook_huffman_and_vq() -> Result<(), String> {
    let quota = CodecQuota::new();

    // Spec §3.2.1 公式例: [2, 4, 4, 4, 4, 2, 3, 3]
    let lengths = [2u8, 4, 4, 4, 4, 2, 3, 3];
    let cb = VorbisCodebook::from_lengths_for_test(
        1,
        &lengths,
        VorbisLookupType::None,
        0.0,
        0.0,
        false,
        Vec::new(),
    )
    .map_err(|e| format!("公式カノニカル木構築失敗: {}", e.message()))?;
    let expected_codes: [(u32, u8, u32); 8] = [
        (0b00, 2, 0),
        (0b0100, 4, 1),
        (0b0101, 4, 2),
        (0b0110, 4, 3),
        (0b0111, 4, 4),
        (0b10, 2, 5),
        (0b110, 3, 6),
        (0b111, 3, 7),
    ];
    let mut bw = TestBitWriter::new();
    for &(code, len, _) in &expected_codes {
        bw.write_huff(code, len);
    }
    let enc = bw.finish();
    let mut br = VorbisBitReader::new(&enc);
    for &(_, _, sym) in &expected_codes {
        let got = cb
            .decode_scalar(&mut br)
            .map_err(|e| format!("ハフマン復号失敗: {}", e.message()))?;
        if got != sym {
            return Err(format!("公式例ハフマン復号不一致: got={got} exp={sym}"));
        }
    }

    // 疎（sparse）コードブック: unused=0 混在
    let sparse_cb = VorbisCodebook::from_lengths_for_test(
        1,
        &[0, 1, 0, 2, 2],
        VorbisLookupType::None,
        0.0,
        0.0,
        false,
        Vec::new(),
    )
    .map_err(|e| format!("疎ハフマン木構築失敗: {}", e.message()))?;
    let mut sbw = TestBitWriter::new();
    sbw.write_huff(0b0, 1);
    sbw.write_huff(0b10, 2);
    sbw.write_huff(0b11, 2);
    let sbytes = sbw.finish();
    let mut sbr = VorbisBitReader::new(&sbytes);
    for exp_sym in [1u32, 3, 4] {
        let got = sparse_cb
            .decode_scalar(&mut sbr)
            .map_err(|e| format!("疎木復号失敗: {}", e.message()))?;
        if got != exp_sym {
            return Err(format!("疎木復号不一致: got={got} exp={exp_sym}"));
        }
    }

    // Ordered コードブックバイナリパース
    let mut obw = TestBitWriter::new();
    obw.write_bits(0x564342, 24);
    obw.write_bits(1, 16);
    obw.write_bits(4, 24);
    obw.write_bit(1); // ordered = 1
    obw.write_bits(1, 5); // start len = 2
    obw.write_bits(4, vorbis_ilog(4)); // 4 entries of len 2
    obw.write_bits(0, 4); // lookup_type = 0
    let obytes = obw.finish();
    let mut obr = VorbisBitReader::new(&obytes);
    let ocb = VorbisCodebook::parse(&mut obr, &quota)
        .map_err(|e| format!("Ordered コードブック解析失敗: {}", e.message()))?;
    if ocb.entries() != 4 {
        return Err(String::from("Ordered コードブックエントリ数不一致"));
    }

    // 有効 0 エントリ: Setup 受理・復号時 Err
    let empty_cb = VorbisCodebook::from_lengths_for_test(
        1,
        &[0, 0],
        VorbisLookupType::None,
        0.0,
        0.0,
        false,
        Vec::new(),
    )
    .map_err(|_| String::from("0 エントリ木が Setup 受理されません"))?;
    let mut ebr = VorbisBitReader::new(&[0x00u8]);
    if empty_cb.decode_scalar(&mut ebr).is_ok() {
        return Err(String::from("0 エントリ木の復号が Err になりません"));
    }

    // 有効 1 エントリ: len=1 受理（bit 0 -> sym, bit 1 -> Err）、len=2 拒否
    let single_cb = VorbisCodebook::from_lengths_for_test(
        1,
        &[0, 1],
        VorbisLookupType::None,
        0.0,
        0.0,
        false,
        Vec::new(),
    )
    .map_err(|_| String::from("単一エントリ木（len=1）が受理されません"))?;
    let mut sg0 = VorbisBitReader::new(&[0x00u8]);
    if single_cb.decode_scalar(&mut sg0) != Ok(1) {
        return Err(String::from("単一エントリ木の bit=0 復号が不正"));
    }
    let mut sg1 = VorbisBitReader::new(&[0x01u8]);
    if single_cb.decode_scalar(&mut sg1).is_ok() {
        return Err(String::from(
            "単一エントリ木の bit=1 が Err で拒否されません",
        ));
    }
    if VorbisCodebook::from_lengths_for_test(
        1,
        &[0, 2],
        VorbisLookupType::None,
        0.0,
        0.0,
        false,
        Vec::new(),
    )
    .is_ok()
    {
        return Err(String::from("単一エントリ木（len=2）が拒否されません"));
    }

    // 過剰割当 / 未完木の拒否
    if VorbisCodebook::from_lengths_for_test(
        1,
        &[1, 1, 2],
        VorbisLookupType::None,
        0.0,
        0.0,
        false,
        Vec::new(),
    )
    .is_ok()
    {
        return Err(String::from("過剰割当ハフマン木が拒否されません"));
    }
    if VorbisCodebook::from_lengths_for_test(
        1,
        &[2, 2, 2],
        VorbisLookupType::None,
        0.0,
        0.0,
        false,
        Vec::new(),
    )
    .is_ok()
    {
        return Err(String::from("未完ハフマン木が拒否されません"));
    }

    // VQ Lookup Type 1 (sequence_p = true) ＆ Type 2 (sequence_p = false)
    let vq1 = VorbisCodebook::from_lengths_for_test(
        2,
        &[2, 2, 2, 2],
        VorbisLookupType::Lattice,
        1.0,
        0.5,
        true,
        vec![2, 4],
    )
    .map_err(|_| String::from("VQ Type 1 構築失敗"))?;
    let mut out2 = [0.0f32; 2];
    vq1.lookup_vq(2, &mut out2)
        .map_err(|_| String::from("VQ Type 1 展開失敗"))?;
    // entry=2 (lv=2): off0=0 (m=2)->val0=1+1=2.0, off1=1 (m=4)->val1=1+2+2.0=5.0
    if out2 != [2.0f32, 5.0f32] {
        return Err(format!("VQ Type 1 sequence_p=true 不一致: {out2:?}"));
    }

    let vq2 = VorbisCodebook::from_lengths_for_test(
        2,
        &[1, 1],
        VorbisLookupType::Direct,
        -1.0,
        0.5,
        false,
        vec![0, 2, 4, 6],
    )
    .map_err(|_| String::from("VQ Type 2 構築失敗"))?;
    vq2.lookup_vq(1, &mut out2)
        .map_err(|_| String::from("VQ Type 2 展開失敗"))?;
    if out2 != [1.0f32, 2.0f32] {
        return Err(format!("VQ Type 2 展開不一致: {out2:?}"));
    }
    Ok(())
}

pub fn test_vorbis_floors_and_residues() -> Result<(), String> {
    // 1. Floor 0 Bark マップ単調性と amp==0 無音・LSP 合成
    let f0 = VorbisFloor0::from_params_for_test(4, 44_100, 64, 8, 64, vec![0], 256, 2048)
        .map_err(|_| String::from("Floor 0 テスト構築失敗"))?;
    let map = f0.bark_map(false);
    let mut prev = 0u16;
    for &v in map {
        if v < prev || v >= 64 {
            return Err(String::from(
                "Floor 0 Bark マップが単調非減少または範囲内ではありません",
            ));
        }
        prev = v;
    }
    let mut curve = [1.0f32; 128];
    f0.synthesize_from_lsp(0, &[0.5, 1.0, 1.5, 2.0], false, &mut curve);
    if curve.iter().any(|&v| v != 0.0f32) {
        return Err(String::from("Floor 0 amp==0 が全ゼロになりません"));
    }
    let lsp_even = [MathF::PI / 3.0f32, (2.0f32 * MathF::PI) / 3.0f32];
    f0.synthesize_from_lsp(255, &lsp_even, false, &mut curve);
    if curve.iter().any(|&v| !v.is_finite() || v <= 0.0f32) {
        return Err(String::from(
            "Floor 0 偶数次 LSP 合成値が非有限または非正です",
        ));
    }
    let lsp_odd = [
        MathF::PI / 4.0f32,
        MathF::PI / 2.0f32,
        (3.0f32 * MathF::PI) / 4.0f32,
    ];
    f0.synthesize_from_lsp(255, &lsp_odd, false, &mut curve);
    if curve.iter().any(|&v| !v.is_finite() || v <= 0.0f32) {
        return Err(String::from(
            "Floor 0 奇数次 LSP 合成値が非有限または非正です",
        ));
    }

    // 2. Floor 1 テーブル境界・単調性・render_point / render_line
    let t0 = FLOOR1_INVERSE_DB_TABLE.first().copied().unwrap_or(0.0);
    let t1 = FLOOR1_INVERSE_DB_TABLE.get(1).copied().unwrap_or(0.0);
    let t254 = FLOOR1_INVERSE_DB_TABLE.get(254).copied().unwrap_or(0.0);
    let t255 = FLOOR1_INVERSE_DB_TABLE.get(255).copied().unwrap_or(0.0);
    if t0 != 1.064_986_3e-7_f32
        || t1 != 1.134_195_1e-7_f32
        || t254 != 0.938_979_8_f32
        || t255 != 1.0f32
    {
        return Err(format!(
            "FLOOR1_INVERSE_DB_TABLE 境界値不一致: [{t0:e}, {t1:e}, {t254}, {t255}]"
        ));
    }
    for i in 1..256usize {
        let a = FLOOR1_INVERSE_DB_TABLE
            .get(i.saturating_sub(1))
            .copied()
            .unwrap_or(0.0);
        let b = FLOOR1_INVERSE_DB_TABLE.get(i).copied().unwrap_or(0.0);
        if !(a < b) {
            return Err(format!(
                "FLOOR1_INVERSE_DB_TABLE が単調増加ではありません: idx={i}"
            ));
        }
    }
    if floor1_render_point(0, 10, 10, 30, 5) != 20 {
        return Err(String::from("floor1_render_point 補間値が不一致"));
    }
    let mut db_line = [0u8; 8];
    floor1_render_line(8, 0, 10, 4, 18, &mut db_line);
    if db_line.first() != Some(&10) || db_line.get(2) != Some(&14) {
        return Err(format!("floor1_render_line 補間値が不一致: {db_line:?}"));
    }

    // 3. Residue Type 0 / 1 / 2 復号と途中 EOF 非エラー終了
    let cls_cb = VorbisCodebook::from_lengths_for_test(
        1,
        &[0, 1],
        VorbisLookupType::None,
        0.0,
        0.0,
        false,
        Vec::new(),
    )
    .map_err(|_| String::from("classbook 構築失敗"))?;
    let vq_cb = VorbisCodebook::from_lengths_for_test(
        2,
        &[1, 1],
        VorbisLookupType::Direct,
        1.0,
        1.0,
        false,
        vec![0, 1, 2, 3], // entry0=[1,2], entry1=[3,4]
    )
    .map_err(|_| String::from("vq_cb 構築失敗"))?;
    let books = [cls_cb, vq_cb];

    let mut rbw = TestBitWriter::new();
    rbw.write_huff(0, 1); // class=0
    rbw.write_huff(0, 1); // entry0 -> [1, 2]
    rbw.write_huff(1, 1); // entry1 -> [3, 4]
    let rbytes = rbw.finish();

    let mut rbufs = vec![vec![0.0f32; 4]; 2];
    let mut cls_sc = Vec::new();
    let mut ilv_sc = Vec::new();

    // Type 0 (stride=2): offset 0 -> [1, 3, 2, 4]
    let res0 = VorbisResidue::from_params_for_test(
        VorbisResidueType::Type0,
        0,
        4,
        4,
        1,
        0,
        1,
        vec![1],
        vec![[1, -1, -1, -1, -1, -1, -1, -1]],
    )
    .map_err(|_| String::from("res0 構築失敗"))?;
    let mut br0 = VorbisBitReader::new(&rbytes);
    res0.decode_submap(
        &mut br0,
        &books,
        4,
        &[0],
        &[false, true],
        &mut rbufs,
        &mut cls_sc,
        &mut ilv_sc,
    )
    .map_err(|e| format!("res0 復号失敗: {}", e.message()))?;
    if rbufs.first().map(|v| v.as_slice()) != Some([1.0f32, 3.0, 2.0, 4.0].as_slice()) {
        return Err(format!(
            "Residue 0 ストライド復元不一致: {:?}",
            rbufs.first()
        ));
    }

    // Type 1 (sequential): offset 0 -> [1, 2, 3, 4]
    let res1 = VorbisResidue::from_params_for_test(
        VorbisResidueType::Type1,
        0,
        4,
        4,
        1,
        0,
        1,
        vec![1],
        vec![[1, -1, -1, -1, -1, -1, -1, -1]],
    )
    .map_err(|_| String::from("res1 構築失敗"))?;
    let mut br1 = VorbisBitReader::new(&rbytes);
    res1.decode_submap(
        &mut br1,
        &books,
        4,
        &[0],
        &[false, true],
        &mut rbufs,
        &mut cls_sc,
        &mut ilv_sc,
    )
    .map_err(|e| format!("res1 復号失敗: {}", e.message()))?;
    if rbufs.first().map(|v| v.as_slice()) != Some([1.0f32, 2.0, 3.0, 4.0].as_slice()) {
        return Err(format!("Residue 1 連続復元不一致: {:?}", rbufs.first()));
    }

    // Type 2 (interleaved 2ch): ch0=[1, 3], ch1=[2, 4]
    let res2 = VorbisResidue::from_params_for_test(
        VorbisResidueType::Type2,
        0,
        4,
        4,
        1,
        0,
        1,
        vec![1],
        vec![[1, -1, -1, -1, -1, -1, -1, -1]],
    )
    .map_err(|_| String::from("res2 構築失敗"))?;
    let mut br2 = VorbisBitReader::new(&rbytes);
    res2.decode_submap(
        &mut br2,
        &books,
        2,
        &[0, 1],
        &[true, false], // 1ch のみ active でも多重化ベクトル全体復号
        &mut rbufs,
        &mut cls_sc,
        &mut ilv_sc,
    )
    .map_err(|e| format!("res2 復号失敗: {}", e.message()))?;
    if rbufs.first().and_then(|v| v.get(..2)) != Some([1.0f32, 3.0].as_slice())
        || rbufs.get(1).and_then(|v| v.get(..2)) != Some([2.0f32, 4.0].as_slice())
    {
        return Err(format!("Residue 2 インターリーブ復元不一致: {rbufs:?}"));
    }

    // 空パケット EOF 到達時の非エラー正常打ち切り
    let mut empty_br = VorbisBitReader::new(&[]);
    res2.decode_submap(
        &mut empty_br,
        &books,
        2,
        &[0, 1],
        &[false, false],
        &mut rbufs,
        &mut cls_sc,
        &mut ilv_sc,
    )
    .map_err(|e| format!("Residue 途中 EOF がエラーになりました: {}", e.message()))?;
    Ok(())
}
