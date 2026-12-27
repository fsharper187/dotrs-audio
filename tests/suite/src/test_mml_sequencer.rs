use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use dotrs::System::IO::Hashing::{Crc32, XxHash64};
use dotrs::System::MathF;
use dotrs_audio::{
    ChiptuneSequencer, MmlErrorKind, NotePitch, SeqEvent, SequencerLoopMode, SequencerQuota,
    SequencerState, SongBuilder, SynthSequencer, TrackBuilder, TrackTarget, parse_mml_song,
    parse_mml_track,
};

// Windows MSVC / WSL Debian glibc / WSL Alpine musl 全 3 環境 0 ULP 固定期待値
const EXPECTED_CHIPSEQ_CRC32: u32 = 0x88cbb965;
const EXPECTED_CHIPSEQ_XXH64: u64 = 0x4a11e4937461cc65;

fn f32_to_le_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len().saturating_mul(4));
    for &s in samples {
        out.extend_from_slice(&s.to_bits().to_le_bytes());
    }
    out
}

fn count_rising_zero_crossings(samples: &[f32]) -> usize {
    let mut count = 0usize;
    let mut prev = samples.first().copied().unwrap_or(0.0f32);
    for &s in samples.iter().skip(1) {
        if prev < 0.0f32 && s >= 0.0f32 {
            count = count.saturating_add(1);
        }
        prev = s;
    }
    count
}

fn calc_energy(samples: &[f32]) -> f32 {
    let mut sum = 0.0f32;
    for &s in samples {
        sum += s * s;
    }
    sum
}

pub fn test_mml_grammar_tuplets_repeats_and_builder() -> Result<(), String> {
    let quota = SequencerQuota::new();

    // 1. 基本文法・付点・複付点・直接 tick・3連符・タイ・コメント・小節線
    let basic_mml = r#"
        ; 行コメントテスト
        // ダブルスラッシュコメント
        t120 l8 o4 q7 v12 | c c+ d# e- f= g4. a4.. b%12 | { c d e }4 | c8 & c8 c8 & d8 | ( ) r8
    "#;
    let track = parse_mml_track(TrackTarget::ChiptunePulse1, basic_mml, &quota)
        .map_err(|e| format!("基本 MML 解析失敗: {e}"))?;
    if track.events().is_empty() {
        return Err(String::from("基本 MML のイベントが空です"));
    }
    // 期待 tick 合計:
    // c(48)+c+(48)+d#(48)+e-(48)+f=(48)+g4.(144)+a4..(168)+b%12(12)
    // +{cde}4(96)+c8&c8(96)+c8&d8(96)+r8(48) = 900
    if track.total_ticks() != 900 {
        return Err(format!(
            "基本 MML の合計 tick 不一致: expected=900, got={}",
            track.total_ticks()
        ));
    }

    // 2. 連符単独確認（{ c d e }4 == 96 ticks、端数連符 { c d e f g }4 == 96 ticks）
    let t3 = parse_mml_track(TrackTarget::ChiptunePulse1, "{ c d e }4", &quota)
        .map_err(|e| format!("3連符解析失敗: {e}"))?;
    if t3.total_ticks() != 96 {
        return Err(format!("3連符合計 tick 不正: {}", t3.total_ticks()));
    }
    let t5 = parse_mml_track(TrackTarget::ChiptunePulse1, "{ c d e f g }4", &quota)
        .map_err(|e| format!("5連符解析失敗: {e}"))?;
    if t5.total_ticks() != 96 {
        return Err(format!("5連符合計 tick 不正: {}", t5.total_ticks()));
    }

    // 3. リピート脱出 ':' およびネストリピート展開
    let rep = parse_mml_track(TrackTarget::ChiptunePulse1, "l8 [ c d : e ]2", &quota)
        .map_err(|e| format!("脱出リピート解析失敗: {e}"))?;
    // 周回1: c,d,e (144 ticks) + 周回2: c,d (96 ticks) = 240 ticks
    if rep.total_ticks() != 240 {
        return Err(format!("脱出リピート tick 不正: {}", rep.total_ticks()));
    }
    let nested = parse_mml_track(TrackTarget::ChiptunePulse1, "l8 [ c [ d e ]2 ]2", &quota)
        .map_err(|e| format!("ネストリピート解析失敗: {e}"))?;
    // 1周: c(48) + 2*(d(48)+e(48)) = 240 -> 2周 = 480
    if nested.total_ticks() != 480 {
        return Err(format!(
            "ネストリピート tick 不正: {}",
            nested.total_ticks()
        ));
    }

    // 4. 5ch 段組み複数行継続結合＋終端 tick 自動整列
    let multi = r#"
        @tempo 150
        P1: @d1 v12 o5 l8 c d e f
        P2: @d2 v10 o4 l4 g a
        TRI: o3 l4 c g
        NOISE: @nm0 v9 l8 n4 n8 n4 n8
        DPCM: @dpcm 0,64 l4 n12 n14
        P1: g a b > c
    "#;
    let song = parse_mml_song(multi, &quota).map_err(|e| format!("5ch MML 解析失敗: {e}"))?;
    if song.track_count() != 5 {
        return Err(format!("5ch トラック数不正: {}", song.track_count()));
    }
    // P1 が 8 個の 8 分音符 = 384 ticks で最長、他トラックも 384 へ整列
    if song.total_ticks() != 384 {
        return Err(format!("5ch 整列 tick 不正: {}", song.total_ticks()));
    }
    for trk in song.tracks() {
        if trk.total_ticks() != 384 {
            return Err(String::from("全トラックの終端 tick が整列されていません"));
        }
    }

    // 5. SongBuilder / TrackBuilder と MML コンパイル結果の完全同一波形一致検証
    let mml_cmp = "P1: t140 @d1 v15 q8 o4 l8 c4 e8 g8 & g8";
    let score_mml = parse_mml_song(mml_cmp, &quota).map_err(|e| format!("比較 MML 失敗: {e}"))?;
    let score_builder = SongBuilder::new()
        .with_ppqn(96)
        .with_initial_bpm(140)
        .add_track(
            TrackBuilder::new(TrackTarget::ChiptunePulse1)
                .duty(1)
                .volume(15)
                .step_note(NotePitch::Midi(60), 96, 96)
                .step_note(NotePitch::Midi(64), 48, 48)
                .step_tied_note(NotePitch::Midi(67), 48)
                .step_note(NotePitch::Midi(67), 48, 48),
        )
        .compile(&quota)
        .map_err(|e| format!("SongBuilder コンパイル失敗: {e}"))?;

    let mut seq_a = ChiptuneSequencer::create(score_mml, 44_100, SequencerLoopMode::OneShot)
        .map_err(|_| String::from("比較 MML シーケンサ構築失敗"))?;
    let mut seq_b = ChiptuneSequencer::create(score_builder, 44_100, SequencerLoopMode::OneShot)
        .map_err(|_| String::from("比較 Builder シーケンサ構築失敗"))?;
    let mut buf_a = vec![0.0f32; 512];
    let mut buf_b = vec![0.0f32; 512];
    let _ = seq_a.render_stereo(&mut buf_a);
    let _ = seq_b.render_stereo(&mut buf_b);
    for (idx, (a, b)) in buf_a.iter().zip(buf_b.iter()).enumerate() {
        if a.to_bits() != b.to_bits() {
            return Err(format!(
                "SongBuilder と MML の出力波形が不一致: idx={idx}, mml={a}, builder={b}"
            ));
        }
    }

    // イベント種別の最小検証（kt 移調）
    let kt_trk = parse_mml_track(TrackTarget::ChiptunePulse1, "kt2 o4 c4", &quota)
        .map_err(|e| format!("kt 移調解析失敗: {e}"))?;
    let first_note = kt_trk.events().iter().find_map(|ev| match ev.event {
        SeqEvent::NoteOn {
            pitch: NotePitch::Midi(m),
            ..
        } => Some(m),
        _ => None,
    });
    if first_note != Some(62) {
        return Err(format!("kt2 移調結果不正: {first_note:?}"));
    }

    Ok(())
}

pub fn test_mml_errors_and_quota_defense() -> Result<(), String> {
    let quota = SequencerQuota::new();

    // 1. 構文エラー・位置情報検証
    let e_unclosed = parse_mml_song("P1:\n  [ c d e", &quota).err();
    let Some(err_u) = e_unclosed else {
        return Err(String::from("未閉じ '[' がエラーになりません"));
    };
    if err_u.kind() != MmlErrorKind::UnclosedRepeatBracket
        || err_u.line() != 2
        || err_u.column() != 3
    {
        return Err(format!("未閉じ '[' の診断位置が不正です: {err_u}"));
    }

    let e_unmatched = parse_mml_song("c d ]2", &quota).err();
    if e_unmatched.map(|e| e.kind()) != Some(MmlErrorKind::UnmatchedRepeatEnd) {
        return Err(String::from("孤立 ']' が拒否されません"));
    }

    let e_tuplet = parse_mml_song("P1: { c d", &quota).err();
    if e_tuplet.map(|e| e.kind()) != Some(MmlErrorKind::UnclosedTuplet) {
        return Err(String::from("未閉じ '{' が拒否されません"));
    }

    let e_empty_tup = parse_mml_song("P1: { }4", &quota).err();
    if e_empty_tup.map(|e| e.kind()) != Some(MmlErrorKind::EmptyTuplet) {
        return Err(String::from("空連符 '{}' が拒否されません"));
    }

    let e_bad_len = parse_mml_song("P1: c0", &quota).err();
    if e_bad_len.map(|e| e.kind()) != Some(MmlErrorKind::InvalidNoteLength) {
        return Err(String::from("不正音長 c0 が拒否されません"));
    }

    let e_oct = parse_mml_song("P1: o8 > c", &quota).err();
    if e_oct.map(|e| e.kind()) != Some(MmlErrorKind::InvalidOctave) {
        return Err(String::from("オクターブ範囲外が拒否されません"));
    }

    let e_dup_loop = parse_mml_song("P1: c $ d $ e", &quota).err();
    if e_dup_loop.map(|e| e.kind()) != Some(MmlErrorKind::DuplicateMasterLoopPoint) {
        return Err(String::from("重複 '$' が拒否されません"));
    }

    let e_unknown_hdr = parse_mml_song("FOO: c d", &quota).err();
    if e_unknown_hdr.map(|e| e.kind()) != Some(MmlErrorKind::UnknownTrackHeader) {
        return Err(String::from("未知トラックヘッダが拒否されません"));
    }

    // 2. SequencerQuota 全 5 上限防御
    let q_bytes = SequencerQuota::new().with_max_mml_source_bytes(8);
    if parse_mml_song("P1: c d e f g", &q_bytes)
        .err()
        .map(|e| e.kind())
        != Some(MmlErrorKind::SourceTooLarge)
    {
        return Err(String::from("max_mml_source_bytes 超過が拒否されません"));
    }

    let q_depth = SequencerQuota::new().with_max_mml_loop_depth(1);
    if parse_mml_song("[ [ c ]2 ]2", &q_depth)
        .err()
        .map(|e| e.kind())
        != Some(MmlErrorKind::LoopDepthExceeded)
    {
        return Err(String::from("max_mml_loop_depth 超過が拒否されません"));
    }

    let q_iter = SequencerQuota::new().with_max_mml_loop_iterations(4);
    if parse_mml_song("[ c ]5", &q_iter).err().map(|e| e.kind())
        != Some(MmlErrorKind::LoopIterationsExceeded)
    {
        return Err(String::from("max_mml_loop_iterations 超過が拒否されません"));
    }

    let q_events = SequencerQuota::new().with_max_events_per_track(3);
    if parse_mml_song("P1: c d e f", &q_events)
        .err()
        .map(|e| e.kind())
        != Some(MmlErrorKind::TooManyEvents)
    {
        return Err(String::from("max_events_per_track 超過が拒否されません"));
    }

    let q_tracks = SequencerQuota::new().with_max_sequencer_tracks(2);
    if parse_mml_song("P1: c\nP2: d\nTRI: e", &q_tracks)
        .err()
        .map(|e| e.kind())
        != Some(MmlErrorKind::TooManyTracks)
    {
        return Err(String::from("max_sequencer_tracks 超過が拒否されません"));
    }

    Ok(())
}

pub fn test_sequencer_loop_tempo_scale_and_synth_seq() -> Result<(), String> {
    const SR: u32 = 44_100;
    let quota = SequencerQuota::new();

    // 1. '$' マスターループ複数周回検証
    let loop_mml = r#"
        @tempo 240
        P1: @d1 v12 o5 l8 c $ d e f g
        P2: @d2 v9 o4 l8 r $ g a b > c
        TRI: o3 l4 c $ g c
        NOISE: v8 l8 r $ n6 n4 n6 n4
    "#;
    let mut seq =
        ChiptuneSequencer::create_from_mml(loop_mml, SR, SequencerLoopMode::Infinite, &quota)
            .map_err(|_| String::from("ループシーケンサ構築失敗"))?;
    let mut chunk = vec![0.0f32; 2_048];
    let mut energy = 0.0f32;
    for _ in 0..70 {
        let _ = seq.render_stereo(&mut chunk);
        for &s in &chunk {
            if !s.is_finite() || s < -1.0f32 || s > 1.0f32 {
                return Err(format!("ループ波形異常サンプル: {s}"));
            }
        }
        energy += calc_energy(&chunk);
    }
    if seq.completed_loops() < 2 || energy <= 1.0f32 {
        return Err(format!(
            "マスターループ周回または出力エネルギー不足: loops={}, energy={energy}",
            seq.completed_loops()
        ));
    }

    // 2. tempo_scale 1.0 vs 1.25（所要サンプル数比 0.8 ＆ 音高不変）
    let tone_mml = "P1: t120 @d2 v14 o4 q8 a1";
    let mut s_norm =
        ChiptuneSequencer::create_from_mml(tone_mml, SR, SequencerLoopMode::OneShot, &quota)
            .map_err(|_| String::from("通常速度シーケンサ構築失敗"))?;
    let mut s_fast =
        ChiptuneSequencer::create_from_mml(tone_mml, SR, SequencerLoopMode::OneShot, &quota)
            .map_err(|_| String::from("倍速シーケンサ構築失敗"))?;
    s_fast.set_tempo_scale(1.25f32);

    let mut norm_samples = 0usize;
    let mut fast_samples = 0usize;
    let mut norm_head = Vec::with_capacity(4_410);
    let mut fast_head = Vec::with_capacity(4_410);
    let mut tmp = [0.0f32; 256];

    while s_norm.state() == SequencerState::Playing && norm_samples < 120_000 {
        let _ = s_norm.render_mono(&mut tmp);
        if norm_head.len() < 4_410 {
            norm_head.extend_from_slice(&tmp);
        }
        norm_samples = norm_samples.saturating_add(tmp.len());
    }
    while s_fast.state() == SequencerState::Playing && fast_samples < 120_000 {
        let _ = s_fast.render_mono(&mut tmp);
        if fast_head.len() < 4_410 {
            fast_head.extend_from_slice(&tmp);
        }
        fast_samples = fast_samples.saturating_add(tmp.len());
    }
    let ratio = (fast_samples as f32) / (norm_samples.max(1) as f32);
    if MathF::abs(ratio - 0.8f32) > 0.03f32 {
        return Err(format!(
            "tempo_scale(1.25) の所要サンプル比が期待値 0.8 から乖離: {ratio}"
        ));
    }
    let zc_norm = count_rising_zero_crossings(&norm_head);
    let zc_fast = count_rising_zero_crossings(&fast_head);
    if zc_norm.abs_diff(zc_fast) > 2 {
        return Err(format!(
            "tempo_scale 変更で音高が変化しています: norm_zc={zc_norm}, fast_zc={zc_fast}"
        ));
    }

    // 3. 分割描画サイズ不変性（0 ULP）
    let mut c_bulk =
        ChiptuneSequencer::create_from_mml(loop_mml, SR, SequencerLoopMode::Infinite, &quota)
            .map_err(|_| String::from("一括シーケンサ構築失敗"))?;
    let mut c_part =
        ChiptuneSequencer::create_from_mml(loop_mml, SR, SequencerLoopMode::Infinite, &quota)
            .map_err(|_| String::from("分割シーケンサ構築失敗"))?;
    let mut out_bulk = vec![0.0f32; 512];
    let mut out_part = vec![0.0f32; 512];
    let _ = c_bulk.render_stereo(&mut out_bulk);
    let mut pos = 0usize;
    while pos < 512 {
        let take = (512 - pos).min(34);
        if let Some(sub) = out_part.get_mut(pos..pos.saturating_add(take)) {
            let _ = c_part.render_stereo(sub);
        }
        pos = pos.saturating_add(take);
    }
    for (idx, (a, b)) in out_bulk.iter().zip(out_part.iter()).enumerate() {
        if a.to_bits() != b.to_bits() {
            return Err(format!(
                "シーケンサ分割描画不一致: idx={idx}, bulk={a}, part={b}"
            ));
        }
    }

    // 4. SynthSequencer（S1〜S3 ステレオ非対称パンニング）
    let synth_mml = r#"
        @tempo 150
        S1: @w4 @adsr 2,40,70,50 @flt 1,1800,120 @pan -90 v14 o4 c4 e4
        S2: @w2 @d1 @adsr 5,60,65,80 @pan 90 v12 o5 g4 b4
        S3: @w3 @adsr 3,30,80,40 @pan 0 v11 o3 c2
    "#;
    let mut sseq =
        SynthSequencer::create_from_mml(synth_mml, SR, SequencerLoopMode::Infinite, &quota)
            .map_err(|_| String::from("SynthSequencer 構築失敗"))?;
    let mut s_buf = vec![0.0f32; 2_048];
    let _ = sseq.render_stereo(&mut s_buf);
    let mut e_l = 0.0f32;
    let mut e_r = 0.0f32;
    for pair in s_buf.chunks_exact(2) {
        let l = pair.first().copied().unwrap_or(0.0f32);
        let r = pair.get(1).copied().unwrap_or(0.0f32);
        e_l += l * l;
        e_r += r * r;
    }
    if e_l <= 0.1f32 || e_r <= 0.1f32 || MathF::abs(e_l - e_r) < 0.01f32 {
        return Err(format!(
            "SynthSequencer のステレオ非対称出力が不正: L={e_l}, R={e_r}"
        ));
    }

    Ok(())
}

pub fn test_chiptune_sequencer_zero_ulp_digest() -> Result<(), String> {
    const SR: u32 = 44_100;
    let quota = SequencerQuota::new();
    let mml = r#"
        @tempo 180
        P1: @d1 @arp 4,7,8 @vib 8,16,35 v13 o5 l8 c $ e g > c < g e
        P2: @d2 @dt -5 v10 o4 l8 c $ g c g
        TRI: o3 l8 c $ c g c g
        NOISE: @nm0 v9 l8 n5 $ n6 n4 n6 n4
        DPCM: @dpcm 0,64 l4 n12 $ n14 n10
    "#;
    let mut seq = ChiptuneSequencer::create_from_mml(mml, SR, SequencerLoopMode::Infinite, &quota)
        .map_err(|_| String::from("0 ULP シーケンサ構築失敗"))?;

    let mut out = vec![0.0f32; 4_096];
    let half = 2_048usize;
    if let Some(first_half) = out.get_mut(..half) {
        let _ = seq.render_stereo(first_half);
    }
    seq.set_tempo_scale(1.25f32);
    if let Some(second_half) = out.get_mut(half..) {
        let _ = seq.render_stereo(second_half);
    }

    let bytes = f32_to_le_bytes(&out);
    let crc = Crc32::hash_to_u32(&bytes);
    let xxh = XxHash64::hash_to_u64(&bytes);
    if EXPECTED_CHIPSEQ_CRC32 == 0 || EXPECTED_CHIPSEQ_XXH64 == 0 {
        return Err(format!(
            "DIGEST_INIT_CHIPSEQ crc={crc:#010x} xxh={xxh:#018x}"
        ));
    }
    if crc != EXPECTED_CHIPSEQ_CRC32 || xxh != EXPECTED_CHIPSEQ_XXH64 {
        return Err(format!(
            "ChiptuneSequencer 0 ULP ダイジェスト不一致: got=({crc:#010x},{xxh:#018x})"
        ));
    }
    Ok(())
}
