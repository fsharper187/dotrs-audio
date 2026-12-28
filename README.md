# dotrs-audio (v0.1.12)

`dotrs` v1.3 を基盤とする、外部 crates.io 依存ゼロ・`#![no_std]` クロスプラットフォーム オーディオライブラリです。

## 主な特徴（v0.1.12：Phase C 第 13 弾・v2 ロードマップ完結）

- **WavPack（`.wv` / `.wvc`）可逆／ハイブリッド＋補正コーデック統合（`wavpack` / `codec-wavpack`）**
  - **可逆（Lossless）**：8 / 16 / 24 / 32-bit LPCM（`ID_INT32_INFO` + `.wvx` 拡張ビットストリームで 32-bit フルスケール完全可逆）・32-bit IEEE Float（`ID_FLOAT_INFO` + `.wvx` で正規化・非正規化・`-0.0` を完全可逆保持）・モノラル／独立ステレオ／Joint Stereo M/S／`FALSE_STEREO`・マルチチャンネル（`INITIAL_BLOCK..FINAL_BLOCK` + `ID_CHANNEL_INFO`）・非標準カスタムレート（`ID_SAMPLE_RATE`）に対応。
  - **ハイブリッド非可逆 ＋ `.wvc` 補正**：閉ループ予測・適応 3-Median Golomb-Rice・オプション 1 次ノイズシェーピングを備えた Hybrid Lossy `.wv` 単体再生（`.wv` ブロック CRC 検証付き）および `.wvc` 補正ストリーム併用時の **1 ビット誤差なし完全可逆復元**（`.wvc` ロスレス CRC 検証付き）。
  - **サンプルフレーム精度シーク＆自動判別**：`b"wvpk"` 自動判別（`probe_container` / `open_decoder`）とブロック境界学習索引による `.wv` 単体・`.wv + .wvc` 同期 `seek_to_frame` を完備。
- **SMF（Standard MIDI File `.mid` Format 0 / 1）パーサ・ライター ＆ `dotrs-audio-synth` 内蔵レンダリング統合（`smf` / `codec-smf`）**
  - **外部サウンドフォント（`.sf2` 等）完全不要**：`MThd` / `MTrk`・28-bit VLQ・SMF 1.0 Running Status（Meta / SysEx 直後のリセット厳密準拠）・SMPTE（`-24 / -25 / -29 / -30` fps）・`u128` 整数テンポマップ・`CC 111` / `"loopStart"` / `"loopEnd"` ループタグ抽出・`CodecQuota` Midi-bomb 防御・Format 0 / 1 ライターをクリーンルーム実装。
  - **2 種類の音色プロファイル（`SmfTimbreProfile`）**：`GeneralSynth`（GM1 128 プログラム 16 ファミリー ＋ Ch.10 パーカッション［ハイハットチョーク対応］）および `ChiptuneNes`（2A03 ファミコン風 8-bit アレンジモード）を搭載し、16ch MIDI コントローラ（CC 7 / 10 / 11 / 64 / 120 / 121 / 123, PitchBend, RPN `0,0`）・`dotrs::System::MathF` 定電力パンニングにより 3 環境ビット完全一致の PCM を `AudioDecoder` / `open_decoder` / `AudioOutputStream` / `.wav` へ出力。

## 継承機能（v0.1.11：Phase C 第 12 弾）

- **ALAC（Apple Lossless）＆ CAF / M4A 音声トラック抽出・双方向コーデック統合（`alac` / `codec-alac`）**
  - **16 / 20 / 24 / 32-bit・1〜8ch 完全可逆双方向変換**：`ALACSpecificConfig`（24B）/ `chan`（24B）/ `alac` FullBox / 旧 `frma+alac` Magic Cookie 解析・生成、MSB-first ビットストリーム（`ID_SCE` / `ID_CPE` / `ID_LFE` / `ID_DSE` / `ID_FIL` / `ID_END`・escape 非圧縮自動退避）、Shifted LSB 分離結合、ステレオ相関除去、動的 LMS 適応 FIR 予測器、Adaptive Golomb-Rice（`M = 2^k - 1` 切断二進・ゼロラン `zmode`）をクリーンルーム実装。
  - **Apple Core Audio Format（`.caf`）**：`alac` / `lpcm`（signed 8/16/24/32 BE/LE・float 32/64 BE/LE）双方向デコード＆エンコード、7-bit BE 可変長 `pakt`、最終 `data size == -1`、`mPrimingFrames` / `mRemainderFrames` サンプル精度トリミング＆シーク、`info` 辞書対応。
  - **ISO BMFF / M4A（`.m4a`）**：複数 `trak` からの `soun` 音声トラック列挙・抽出（`probe_m4a_tracks` / `M4aDecoder::open_track`）、前置／後置 `moov`、`stts` / `stsc` / `stsz` / `stz2` / `stco` / `co64` / `elst`、`largesize` 64-bit ボックス、二分探索サンプル精度シーク、`M4aEncoder`（4 GiB 超 `largesize` `mdat`・`co64` 自動昇格）を完備。

## 継承機能（v0.1.10：Phase C 第 11 弾）

- **Xiph.Org Vorbis I ＆ Ogg Vorbis I ストリーミングエンコーダ統合（`vorbis` / `codec-vorbis`）**
  - **LSB-first ビットパッカ・完全ハフマン木・2D Lattice VQ**：`VorbisBitWriter`、`vorbis_float32_pack`（純粋整数ビット演算・0 ULP）、Kraft 等式厳密満足の完全ハフマン木 5 帳（Floor 1 スカラ・Residue 分類・3 段 17×17 Lattice VQ）をクリーンルーム実装。
  - **4 形状ハイブリッド窓・高速順方向 MDCT・過渡検出**：`dotrs::System::MathF` ベース `O(N log N)` `VorbisMdct`（`VorbisImdct` 転置・Unity Gain `1.0`）、短長ブロック自動切替（既定 `256 / 2048`）、Bark 節点 Floor 1 フィッティング（ピーク持ち上げ・デコーダ同一曲線再合成）、Square-Polar ステレオ結合（2ch `Residue Type 2` / その他 `Type 1`）、品質スケーリング（`-0.1..=1.0`）を完備。
  - **サンプル精度ギャップレス `OggVorbisEncoder<W>`（`AudioEncoder` 実装）**：BOS 単独 Packet 1・Packet 3 直後フラッシュ境界、$t=0$ プライミング＆EOS `granule_position` 厳密トリム、`VorbisComment` ＆ゲーム用ループタグ（`LOOPSTART` / `LOOPLENGTH` / `LOOPEND`）、およびファサード `encode_vorbis_bytes` / `encode_vorbis_file` / `write_vorbis_file_with_options` を提供。

## 継承機能（v0.1.9：Phase C 第 10 弾）

- **Opus（IETF RFC 6716 / RFC 8251）パケットエンコーダ ＆ RFC 7845 Ogg Opus ストリーミングエンコーダ統合（`opus` / `codec-opus`）**
  - **双方向 `OpusRangeEncoder` ＆ 全 3 モード・全 32 TOC 構成**：`RangeDecoder` と完全鏡像の前方算術レンジ符号＋後方生ビット共有（VBR 最小サイズ確定・CBR 固定長パディング確定・1/8 bit `tell_frac`）、SILK-only（閉ループ LTP/LPC・2 段 NLSF VQ・Shell 符号化・LBRR In-band FEC）、CELT-only（120 サンプル TDAC 順方向 MDCT・21 eBands・高速 PVQ + CWRS）、Hybrid（単一レンジコーダ協調・40 サンプル遅延整合）をクリーンルーム実装。
  - **CBR / CVBR / VBR ビットレート制御 ＆ マルチストリーム**：`OpusApplication::{Voip, Audio, LowDelay}`、`OpusModePolicy::{Auto, ForceSilk, ForceHybrid, ForceCelt}`、`OpusBitrateMode::{Vbr, Cvbr, Cbr}`、Family `0 / 1 / 255` 対応 `OpusMultistreamEncoder`（RFC 6716 Appendix B 自己区切り結合）を提供。
  - **RFC 7845 `OggOpusEncoder<W>`（`AudioEncoder` 実装）**：BOS 単独 `OpusHead`・独立 `OpusTags`（既定ベンダ `"dotrs-audio 0.1.9"`・ゲーム用ループタグ `LOOPSTART` / `LOOPLENGTH` / `LOOPEND`）・任意入力レート→48 kHz 決定論リサンプル・`pre_skip` 遅延補償＆EOS `granule_position` サンプル精度トリム・ファサード `encode_opus_bytes` / `encode_opus_file` を完備。

## 継承機能（v0.1.8：Phase C 第 9 弾）

- **Opus（IETF RFC 6716 / RFC 8251）パケットデコーダ ＆ RFC 7845 Ogg Opus ストリーミングデコーダ統合（`opus` / `codec-opus`）**
  - **TOC 全 32 構成・双方向 `RangeDecoder`**：Code `0 / 1 / 2 / 3`（CBR / VBR / RFC 8251 §4 パディング検証・120 ms 上限防御）・Appendix B 自己区切りマルチストリーム分割・前方算術レンジ＋後方生ビット共有 `RangeDecoder`（1/8 bit 精密 `tell_frac`・Laplace 復号）をクリーンルーム実装。
  - **SILK / CELT / Hybrid 統合復号 ＆ PLC / In-band FEC（LBRR）**：SILK（NB/MB/WB、2 段 NLSF 逆量子化＋RFC 8251 §6/§7 安定化・LPC 合成・MS→LR 予測＋§3 リセット・決定論リサンプラ）、CELT（21 eBands、RFC 8251 §8 エネルギー上限、動的配分、CWRS PVQ、TF/Spread/Intensity/Dual Stereo、§9 Hybrid Folding、混合基数 IMDCT、Comb ポストフィルタ、De-emphasis）、Hybrid（同一 `RangeDecoder` 引き継ぎ＋5 ms 冗長遷移）を完備。`conceal_packet_f32` / `conceal_packet_i16`（PLC）および `decode_fec_f32` / `decode_fec_i16`（LBRR 復元・不在時 PLC 自動退避）を提供。
  - **RFC 7845 Ogg Opus（`OpusDecoder`）**：`OpusHead`（version `1..=15`・Q7.8 `output_gain`・Family `0 / 1 / 255`）・`OpusTags`（複数ページ跨ぎ・`R128_TRACK_GAIN` / `R128_ALBUM_GAIN`・ゲーム用ループタグ `LOOPSTART` / `LOOPLENGTH` / `LOOPEND`・`OpusGaplessInfo`）・BOS/`OpusTags` ページ隔離検証・`pre_skip` 先頭破棄・EOS エンドトリム・最低 80 ms（3,840 サンプル）プリロール収束付きサンプル精度 `seek_to_frame` に対応。

## 継承機能（v0.1.7：Phase C 第 8 弾）

- **MP3（ISO/IEC 11172-3 / 13818-3 / MPEG-2.5 Layer III）ストリーミングデコーダ統合（`mp3` / `codec-mp3`）**
  - **全 9 サンプルレート・2 フレーム連続同期ロック**：MPEG-1（44.1 / 48 / 32 kHz）、MPEG-2 LSF（22.05 / 24 / 16 kHz）、MPEG-2.5（11.025 / 12 / 8 kHz）の Layer III（Mono / Stereo / Joint Stereo [MS & IS] / Dual Channel、CRC-16 対応）に対応。単発偽同期バイトのスキップ、Layer I / II の安全拒否、`CodecQuota` 防御を完備。
  - **タグスキップ ＆ ギャップレス再生情報解析（`Mp3GaplessInfo`）**：先頭連続 ID3v2（v2.2 / v2.3 / v2.4、Synchsafe、Footer、`iTunSMPB` コメント軽量抽出）、末尾 ID3v1 / ID3v1+ / APEv1-2 / Lyrics3v2 境界除外、第 1 フレーム Xing / Info / LAME Info Tag / Fraunhofer VBRI 解析（メタデータ専用フレームは音声出力および `BitReservoir` 蓄積から除外）を実装。デコーダ固有合成遅延 `MP3_DECODER_DELAY = 529` を自動補正し、`Mp3DecodeOptions::with_gapless_trim(bool)`（既定 `true`）で 1 サンプル単位のシームレスループ再生に対応。
  - **3 環境 0 ULP 完全決定論 DSP ＆ サンプル精度シーク**：固定容量 `Mp3BitReservoir`（4096B）、ISO Table B.7 ハフマン復号（Big-values + `linbits` + Count1 A/B）、`dotrs::System::MathF` のみによる逆量子化・MS / Intensity Stereo（MPEG-1 & LSF）・Short / Mixed（8000 Hz 72 線境界含む）Reordering・Alias Reduction・36/12 点 IMDCT（Type 0..3 窓）・Table B.3 32 帯域ポリフェーズ合成をクリーンルーム実装。`seek_to_frame` はリザーバ事前充填＋直前 2 フレーム状態収束ウォームアップにより、通し復号と 0 ULP で完全一致。

## 継承機能（v0.1.6：Phase C 第 7 弾）

- **Ogg Vorbis I デコーダ ＆ ゲーム用ループタグ解析統合（`vorbis` / `codec-vorbis`）**
  - **Xiph.Org Vorbis I 仕様準拠ストリーミングデコーダ `VorbisDecoder`**：LSB-first `VorbisBitReader`、疎/密/Ordered カノニカルハフマン復号木（0/1 エントリ・完全木厳格検証）＆ VQ Lookup 1/2、Floor Type 0（Bark マップ＋LSP 余弦積）＆ Floor Type 1（近傍予測・Bresenham・256 段階逆 dB 表）、Residue Type 0/1/2（パケット途中 EOF 耐性付き）、Mapping Type 0 ＆ Square Polar 逆チャネル結合をクリーンルーム実装。
  - **3 環境 0 ULP 高速 O(N log N) IMDCT ＆ Vorbis スロープ窓 Overlap-Add**：`dotrs::System::MathF` と固定順 IEEE-754 演算のみで `64..=8192` ブロック長・長短 4 遷移合成・`NaN`/`Inf`/`-0.0` 正規化を実現。
  - **先頭トリム・EOS 切り詰め・連鎖ストリーム・サンプル精度シーク**：Ogg Granule 二分探索＋Preroll 同期による 1 サンプル精度 `seek_to_frame`、同一レート/チャネル数の Chained Ogg Vorbis シームレス継続、`probe_container` / `open_decoder` 自動ディスパッチを完備。
  - **ゲーム用ループタグ解析 `VorbisLoopInfo`**：`LOOPSTART` / `LOOP_START` / `LOOPPOINT` / `LOOPLENGTH` / `LOOP_LENGTH` / `LOOPEND` / `LOOP_END`（大文字小文字非依存・ASCII 空白トリム・非パニック安全フォールバック）を自動抽出し、`decode_vorbis_bytes_with_loop` / `decode_vorbis_file_with_loop` で一括取得可能。

## 継承機能（v0.1.5：Phase C 第 6 弾）

- **Ogg コンテナ層（RFC 3533 / RFC 5334 標準準拠）デマルチプレクサ ＆ マルチプレクサ統合（`ogg` / `codec-ogg`）**
  - **直接 MSB-first CRC-32（`0x04C1_1DB7`）**：初期値 `0`・最終 XOR `0`・非反転ルックアップテーブル（直接添字ゼロ）およびページ複製ゼロのストリーミング算出 `compute_ogg_page_crc` を実装。
  - **ページフレーミング ＆ BOS コーデック識別**：固定 27 バイトヘッダ、255 レーシング値テーブル、CRC 検証付き再同期リーダー `OggSyncReader` / `sync_next_page`、および Vorbis / Opus（RFC 7845 §5.1）/ Ogg FLAC（RFC 9639 §10.1）/ Speex / Theora / Skeleton の BOS 属性抽出（`identify_ogg_bos_payload` / `parse_ogg_bos_info`）。
  - **パケット再構成 `OggDemuxer` ＆ 分割 `OggMuxer`**：255 バイト境界・`65_025` バイト終端 `0`B 次ページ分離・複数ページ跨ぎ巨大パケット・同一ページ複数完了パケット Granule `-1`/最終継承規則・多重化シリアルフィルタ・連鎖ストリーム（Chained Ogg）・`CodecQuota` メモリ爆弾防御を完備。
  - **Granule Position 二分探索シーク**：`total_granules` 高速末尾取得、`preroll_granules` 対応 `seek_to_granule`（`P_prev.offset` 着地＋末尾未完了継続セグメント保持によりページ跨ぎパケット欠落ゼロ）。

## 継承機能（v0.1.4：Phase C 第 5 弾）

- **FLAC（IETF RFC 9639 標準準拠）可逆ストリーミングエンコーダ統合（`flac` / `codec-flac`）**
  - **適応型ステレオ相関除去・決定論的 LPC・Rice / Rice2 最適化**：`Independent` / `LeftSide` / `SideRight` / `MidSide` / `Adaptive`（33-bit Side 完全非オーバーフロー `i64` 演算）、Pure IEEE 754 `f64` 四則演算のみによる Welch 放物線窓＋Levinson-Durbin 法（`LPC 1..=32`、`FIXED 0..=4`、`CONSTANT`、`VERBATIM` 安全上限、Wasted Bits 検出）、Rice / Rice2 / Escape 自動選択。
  - **メタデータ生成・シークバック確定・自己検証**：ストリーミング RFC 1321 MD5、CRC-8（`0x07`）/ CRC-16（`0x8005`）、`SEEKTABLE` プレースホルダ予約＆シークバック更新、`VORBIS_COMMENT`（32-bit LE 長さ・キー検証）、`PADDING`、`options.verify` によるフレーム即時復号照合。
  - **生整数 `i32` 完全可逆書き込み ＆ ファサード統合**：圧縮レベル `Level0..=Level8`、`FlacEncoder::create` / `encode_i32` / `write_frames_i32`、`AudioEncoder` 実装、`encode_flac_i32` / `encode_flac_bytes_*` / `write_flac_file_*` および `dotrs_audio::codec::{encode_flac_bytes_with_options, encode_flac_i32_with_options, write_flac_file_with_options, write_flac_i32_file_with_options}` を提供。

## 継承機能（v0.1.3：Phase C 第 4 弾）

- **FLAC（IETF RFC 9639 標準準拠）可逆ストリーミングデコーダ統合（`flac` / `codec-flac`）**
  - **全サブフレーム予測・残差復号対応**：`CONSTANT` / `VERBATIM` / `FIXED(0..=4)` / `LPC(1..=32)`、`i128` 積和による 33-bit Side サブフレーム完全非オーバーフロー復元、Wasted Bits、Partitioned Rice / Rice2（エスケープ含む）。
  - **メタデータ・ステレオ相関・整合性検証**：`STREAMINFO`・`SEEKTABLE`（プレースホルダ除外・昇順検証）・`VORBIS_COMMENT`（LE 長さ・UTF-8）、`Independent` / `LeftSide` / `SideRight` / `MidSide` 相関復元、CRC-8（`0x07`）・CRC-16（`0x8005`）・Pure Safe Rust RFC 1321 ストリーミング MD5 検証。
  - **サンプルフレーム精度シーク ＆ 可逆 `i32` 直接取得**：`SEEKTABLE` と学習済みフレーム索引の二分探索によるフレーム精度 `seek_to_frame`、生符号付き真値 `FlacDecoder::decode_i32` / `decode_flac_i32`、および `dotrs_audio::codec::{decode_flac_bytes_to_f32, decode_flac_bytes_to_i32, decode_flac_file_to_f32, decode_flac_file_to_i32}` を提供。

## 継承機能（v0.1.2：Phase C 第 3 弾）

- **QOA（Quite OK Audio Specification v1.1）双方向ストリーミングデコード・エンコード（`qoa` / `codec-qoa`）**
  - **純粋整数 4-tap Sign-Sign LMS 適応予測コーデック**：浮動小数点非依存（`i64` 昇格除算・重み発散抑止リセット・フレーム境界 `i16` 完全同期）により、Windows MSVC / WSL Debian glibc / WSL Alpine musl の全 3 環境で 1 ビットも違わない決定論的エンコード・デコードを実現。
  - **静的ファイル／ストリーミング両モード対応**：`file_header.samples > 0`（静的モード・$O(1)$ サンプルフレーム精度シーク）および `file_header.samples == 0`（シークバック不要のストリーミングエンコード＋索引二分探索によるフレーム精度シーク）。
  - **仕様厳格検証・クォータ防御**：`1..=31` ch、`1..=16,777,215` Hz、`1..=5,120` サンプル/フレーム、`fsize` 整合、端数スライス 0 埋め、0 フレームファイル拒否、`CodecQuota` 防御を完備。
  - **自動判別・ファサード統合**：`probe_container` / `open_decoder` の `b"qoaf"` 自動接続、`dotrs_audio::codec::{QoaDecoder, QoaEncoder, QoaEncodeOptions, encode_qoa_bytes_*, decode_qoa_bytes_*, write_qoa_file_*}` を提供。

## 継承機能（v0.1.1：Phase C 第 2 弾）

- **AIFF / AIFF-C 双方向ストリーミングデコード・エンコード（`aiff` / `codec-aiff`）**
  - **80-bit IEEE 754（Apple SANE 10 バイト Big-Endian）サンプルレート変換**：純粋整数ビット演算のみ（x87 FPU 非依存・全環境 0 ULP 完全一致）で双方向変換・端数丸め・異常値拒否に対応。
  - **コンテナ構造**：EA IFF-85 `FORM`（`AIFF` / `AIFC`）、`FVER`（`AIFCVersion1`）、`COMM`（Pascal 文字列）、`SSND`（`offset` > 0・先行配置・空ストリーム省略対応）、2 バイト偶数境界パディング、`CodecQuota` チャンク数・メタデータ上限防御。
  - **対応符号化**：標準 `AIFF`（符号付き BE LPCM `8 / 16 / 24 / 32-bit`）、`AIFF-C`（`NONE` / `twos`、`sowt` LE、`raw ` 符号なし 8-bit、`fl32`/`FL32`、`fl64`/`FL64`、`ulaw`/`ULAW`、`alaw`/`ALAW`、QuickTime `ima4` 34B/64 サンプルパケット・フレーム精度シーク・実フレーム数／パケット数互換解釈）。
- **AU / SND（`.au` / `.snd`）双方向ストリーミングデコード・エンコード（`au` / `codec-au`）**
  - **24 バイト Big-Endian ヘッダ ＆ アノテーション**：`data_offset < 24` 拒否、8 バイト境界 NUL パディング付きアノテーション保持、`AU_UNKNOWN_SIZE`（`0xFFFF_FFFF`）ストリーム終端までの安全復号・シーク。
  - **標準 8 符号化完全双方向対応**：`1`（μ-law）、`2`（signed `i8`）、`3`（`i16` BE）、`4`（24-bit BE）、`5`（`i32` BE）、`6`（`f32` BE）、`7`（`f64` BE）、`27`（A-law）、全形式で O(1) サンプルフレーム精度シーク。
- **共通プリミティブ昇格・Feature 独立性**
  - ITU-T G.711（`g711.rs`）・PCM 変換（`pcm.rs`）・IMA ADPCM ステップ演算（`ima_core.rs`）をクレート直下で共有化し、`wav` / `aiff` / `au` の各 Feature を個別有効化した場合でも `-D warnings` 警告ゼロでビルド可能。

## 継承機能（v0.1.0：Phase C 第 1 弾）

- **Stage 1 独立コーデック基盤クレート `dotrs-audio-codec`（PAL / Core / Synth 完全非依存）**
  - `#![no_std]`・`#![forbid(unsafe_code)]`・OS 条件分岐ゼロ・crates.io 依存ゼロ・Stage 1 並列ビルド維持。
  - ストリーミング共通トレイト `AudioDecoder` / `AudioEncoder`、`CodecRead` / `CodecSeek` / `CodecWrite` 抽象、`CodecQuota`（不正巨大ヘッダ・チャンク洪水・アンダーフロー防御）、および 15 種マジックバイト自動判別 `probe_container` / `open_decoder`。
- **WAV / Wave64 / RF64（BW64 互換）完全版 ＆ 全 10 サンプル符号化形式双方向対応**
  - **コンテナ**：標準 RIFF WAVE（`WAVEFORMATEXTENSIBLE` `0xFFFE`・`fact`・未知チャンク 2B パディング）、EBU Tech 3306 RF64 / ITU-R BS.2088 BW64（`ds64` 64-bit サイズ群、`AutoRf64` 4 GiB インプレース自動昇格）、Sony Wave64（16B GUID・8B 境界パディング・64-bit `fact`）。
  - **非圧縮 6 形式**：`LpcmU8`, `LpcmI16Le`, `LpcmI24Le`, `LpcmI32Le`（整数経路 0-bit 完全往復・`valid_bits_per_sample` 対応）、`IeeeFloat32Le`, `IeeeFloat64Le`（サニタイズ付き 0 ULP 完全ビット一致往復）。
  - **圧縮 4 形式**：ITU-T G.711 A-law（`0x0006`）/ μ-law（`0x0007`）（純粋ビット演算・添字ゼロ）、IMA / DVI ADPCM（`0x0011`、4B チャンネルインターリーブ閉ループ量子化）、Microsoft ADPCM（`0x0002`、7 予測器評価付き閉ループ量子化・カスタム係数テーブル受理）。
  - **サンプルフレーム精度シーク**：ADPCM ブロック内端数フレームを含む全形式で 1 フレーム精度 `seek_to_frame` に対応。
- **Stage 2 統合ファサード `dotrs_audio::codec`**
  - Cargo Features（`codec`, `codec-wav`, `all-codecs`）で個別選択可能。
  - `decode_audio_bytes_to_f32` / `decode_audio_file_to_f32` / `encode_wav_bytes_with_options` / `write_wav_file_with_options` および `AudioDecoder` から `AudioOutputStream` へヒープ確保ゼロで供給する `pump_decoder_to_stream` を提供。

## 継承機能（v0.0.12）

- **デバイス列挙・明示選択 API（OS 非依存 ＋ `VirtualDeviceBus`）**
  - `enumerate_output_devices` / `enumerate_capture_devices` / `default_output_device` / `default_capture_device` および `*_with_options` を提供し、再生・録音エンドポイントの一覧取得と既定デバイス照会に対応。
  - `DeviceSelector`（`SystemDefault` / `ById` / `ByNameSubstring`）および `AudioDeviceId` / `AudioDeviceInfo` を追加（空・NUL・制御文字・`max_device_id_bytes` 超過を拒否、`pulse:` / `alsa:` プレフィックス除去・ASCII 大文字小文字非区別部分一致に対応）。
  - Windows WASAPI（`IMMDeviceEnumerator::EnumAudioEndpoints` ＋ `IPropertyStore` `PKEY_Device_FriendlyName`）、Linux PulseAudio UNIX ソケット（`OP_GET_SINK_INFO_LIST` / `OP_GET_SOURCE_INFO_LIST`）、Linux ALSA（`dlopen` `snd_device_name_hint` → `/proc/asound/pcm` + `/dev/snd` フォールバック）を外部リンクゼロで実装。
  - 3 環境共通のヘッドレス実機模擬テスト向けに `VirtualDeviceBus` を提供。
- **切断検知・非ブロッキング自動再接続（`ReconnectPolicy`）**
  - `ReconnectMode`（`Disabled` / `SameDevice` / `SameDeviceThenDefault` / `SystemDefaultOnly`）と `ReconnectPolicy`（試行回数上限・再試行間隔・枯渇時フォールバック）を `AudioOutputOptions` / `AudioCaptureOptions` / `AudioMixerOptions` へ統合。
  - 切断検知時に `StreamState::Reconnecting` へ遷移し、`Stopwatch` 間隔で非ブロッキング再接続（または `try_reconnect_now()` による即時試行）を実行。再接続先のレート・チャンネル変化に合わせて内部リサンプラ・チャンネルマッパ・デクリッカを動的再構成。
  - `AudioMixer` へ `create_with_output` / `open_output` / `attach_output_stream` / `detach_output_stream` / `close_output` および出力状態照会 API を追加。
- **Windows WASAPI 排他モード（`ShareMode::Exclusive`）**
  - `WindowsOutputOptions` / `WindowsCaptureOptions` へ `with_exclusive_period_micros` / `with_exclusive_fallback_to_shared` を追加。
  - 5 形式 PCM パック／アンパック（`Float32` / `Pcm32` / `Pcm24In32` / `Pcm24Packed` / `Pcm16`）、`GetDevicePeriod` 期間交渉、`AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED`（`0x88890019`）再アクティベート整列プロトコル、`EventAsync`（`hnsBufferDuration == hnsPeriodicity`）/ `Polling`（`hnsPeriodicity == 0`）、Loopback+Exclusive 拒否、`exclusive_fallback_to_shared` による共有モード自動退避を実装。
  - 交渉ロジックを `ExclusiveDriverOps` トレイトで純粋抽出し、全 3 環境でステートマシン単体検証を実現。

## 継承機能（v0.0.1〜v0.0.11）

- **Linux ネイティブ録音バックエンド（PulseAudio UNIX ソケット直結 ＋ ALSA `dlopen` / `ioctl` ＋ `LinuxBackendPolicy` 4 モード）**
  - **PulseAudio UNIX ソケット直結録音（`ActiveBackend::PulseSocket`）**：`-lpulse` リンクゼロ（SHM / MEMFD 無効・`MSG_NOSIGNAL` による `SIGPIPE` 抑止）。`GET_SERVER_INFO` による `default_sink_name.monitor` 自動解決（`CaptureMode::Loopback`・拒否時 `@DEFAULT_MONITOR@` 1 回試行・物理マイク誤接続防止）、明示 `fragsize` による低遅延フラグメント受信、分割 `recv` 耐性付き `PulseRecordFramer`、`EventAsync` / `Polling` 駆動、`OP_CORK_RECORD_STREAM` 一時停止・再開、`OP_DELETE_RECORD_STREAM` クリーン終了に対応。
  - **ALSA 2 段録音バックエンド（`-lasound` リンクゼロ）**：
    - Tier 1（`ActiveBackend::AlsaLib`）：`libasound.so.2` を `dlopen(RTLD_LAZY | RTLD_LOCAL)` / `dlsym` で動的ロード（`SND_PCM_STREAM_CAPTURE`・`SND_PCM_NONBLOCK`・`snd_pcm_wait` / `snd_pcm_readi`・`snd_pcm_drop` → `snd_pcm_close` → `dlclose` の厳格寿命順序）。
    - Tier 2（`ActiveBackend::AlsaIoctl`）：最小環境（Alpine 等）向けに `/dev/snd/pcmC*D*c` カーネル `ioctl`（`SNDRV_PCM_IOCTL_READI_FRAMES`、glibc `c_ulong` / musl `c_int` 差異吸収）へ自動退避。
    - `CaptureMode::Loopback` 指定時は `/sys/class/sound/card*/id`（および `/proc/asound/cards`）で `snd-aloop`（`"Loopback"`）の存在を確認し、不在時は物理マイクを誤オープンせず即座に不在エラーを返却。
  - **決定論的 6 形式 PCM デコーダ（`FLOAT_LE` / `S16_LE` / `S32_LE` / `S24_3LE` / `S24_LE` / `U8`）** および `socketpair` 模擬サーバー自己検証を完備。
  - **`LinuxBackendPolicy` 4 モード**（`PulseThenAlsa` / `AlsaThenPulse` / `PulseSocketOnly` / `AlsaOnly`）と `LinuxCaptureOptions::with_drive_mode_override` による柔軟なバックエンド選択・安全弁 4 退避に対応。

## 継承機能（v0.0.1〜v0.0.10）

- **Windows WASAPI 録音バックエンド（`CaptureMode::Microphone` / `CaptureMode::Loopback` × `EventAsync` / `Polling`）**
  - 専用 MTA ワーカースレッド内で `IMMDeviceEnumerator` / `IMMDevice` / `IAudioClient` / `IAudioCaptureClient` の全ライフサイクル（`CoInitializeEx`〜`Release`〜`CoUninitialize`）を完結。
  - 既定録音エンドポイント（`eCapture`）からのマイク入力と、既定出力エンドポイント（`eRender`）＋ `AUDCLNT_STREAMFLAGS_LOOPBACK` によるシステム出力ループバック録音の両対応。
  - `DriveMode::EventAsync`（`AUDCLNT_STREAMFLAGS_EVENTCALLBACK` 拒否時の自動退避・上限 20ms タイムアウト待機による無音ループバック時デッドロック防止）と `DriveMode::Polling`（周期 `2..=10ms`）を共通設定・OS 別上書きで切替可能。
  - `AUDCLNT_BUFFERFLAGS_SILENT` の安全無音化、`WAVEFORMATEXTENSIBLE`（`wValidBitsPerSample` 考慮：Float32 / PCM16 / PCM24 packed / PCM32）変換、リアルタイム経路でのヒープ確保・Mutex ゼロを達成し、`Arc<CaptureRingBuffer>`（Lock-Free SPSC）へ直接プッシュ。
  - デバイス不在・アクセス拒否（`E_ACCESSDENIED` / `E_NOTFOUND`）・録音中切断時の安全弁 4 遷移（`ReturnError` では既録音フレーム回収後に `StreamDisconnected`、`FallbackToNull` では `Null` 自動退避）。`ShareMode::Exclusive` は `UnsupportedFormat` で明示拒否。

## 継承機能（v0.0.1〜v0.0.9）

- **低水準録音（Capture）ストリーム基盤（`dotrs_audio::capture` / `dotrs_audio_core::capture_*` / `dotrs_audio_pal::capture`）**
  - **2 層 `AudioCaptureOptions`**：再生系と対称の OS 非依存オプション（`CaptureTarget::{Hardware, Memory, Null}`, `CaptureMode::{Microphone, Loopback}`, `CaptureOverflowPolicy::DropNewest`, `WindowsCaptureOptions`, `LinuxCaptureOptions`）により、アプリ側に OS 条件分岐を書かずに録音設定を記述可能。
  - **録音用 Safe Lock-Free SPSC `CaptureRingBuffer`**：`#![forbid(unsafe_code)]`・Mutex ゼロ・2 の冪乗スロット・`Acquire`/`Release` 同期に加え、累計書き込み／読み出し／オーバーラン破棄フレーム数のアトミック統計と `f32` / `i16` 双方向読み書き（`PcmRingBuffer::read_frames_i16` 追加）を提供。
  - **録音安全弁 4 点**：
    1. 入力フォーマット自動吸収（チャンネルマッパ ＆ Push 型 Q32.32 固定小数点リサンプラ `CaptureResampler`、任意チャンク分割不変・3 環境 0 ULP 一致）。
    2. オーバーラン保護・復帰境界脱クリック（`CaptureOverrunDeclicker`）。
    3. 入力ゲイン倍率（`0.0..=16.0`）適用後の `NaN` / `±Inf` 無音化・`[-1.0, 1.0]` クランプ・`-0.0 -> +0.0` 正規化。
    4. デバイス不在・切断時の非パニック安全遷移（`ReturnError` では既録音バッファの最後まで回収可能、`FallbackToNull` では `NullCaptureBackend` へ自動退避）。
  - **`MemoryCaptureBackend` / `NullCaptureBackend`**：3 環境共通ヘッドレス E2E 検証用のメモリ波形注入・無音キャプチャバックエンド。

## 継承機能（v0.0.1〜v0.0.8）

- **アセットレス BGM 用 MML パーサ・コンパイラ ＆ マルチトラック・シーケンサ（`dotrs_audio_synth::seq` / `dotrs_audio::sequencer`）**
  - `&[u8]` カーソル走査（範囲スライス・直接添字ゼロ、UTF-8 安全・行/列診断付き）・非再帰リピート展開（`[ ... : ... ]N`）による決定論的 MML コンパイラと、同一中間表現 `SongScore` を共有する `SongBuilder` / `TrackBuilder` API。
  - **5ch `ChiptuneSequencer` ＆ 最大 8ch 汎用 `SynthSequencer`**：Q32.32 固定小数点 tick 進行、`dotrs::System::MathF` による 3 環境 0 ULP 決定論変調（`@arp` / `@vib` / `@slide` / `@dt`）、`$` マスターループ終端自動整列、発音中音高不変のリアルタイム `tempo_scale`（`0.25x〜4.0x`）。
  - **`AudioMixer` BGM 統合**：`play_bgm_mml` / `play_bgm_score` による `MixerBus::Bgm` 直接再生、SE の `ChiptuneChannelMask` 非破壊自動ダッキング連動、Lock-Free SPSC コマンド（`SetBgmTempoScale`, `SetBgmTrackMuted`, `Pause/Resume/Restart/StopBgmSequencer`）。
  - **`AudioOutputStream` 直結送出 ＆ オフライン `.wav` 書き出し**：`fill_stream_from_chiptune_sequencer` / `fill_stream_from_synth_sequencer`、`encode_mml_wav_*` / `write_mml_wav_*_file`。

## 継承機能（v0.0.1〜v0.0.7）

- **高水準リアルタイムゲームミキサー `AudioMixer`（`dotrs_audio::mixer`）**
  - **4 バス構成**（`MixerBus::{Master, Bgm, Sfx, Ui}`）によるバス別ゲイン・パン（`dotrs::System::MathF` による 3 環境 0 ULP 定電力パン／線形パン）・ミュート・ピッチ倍率制御、およびクリックノイズを防ぐフレーム単位の線形スムージング。
  - **ボイスプール管理 ＆ シームレスループ PCM クリップ**：`SynthPatch` / `SfxArchetype` 用シンセボイスプールと `PcmClip`（Q32.32 固定小数点ピッチ可変補間・`OneShot` / `LoopAll` / `LoopRange` サンプル精度シームレスループ）用クリップボイスプール、世代番号付き `VoiceHandle`、優先度保護付き `VoiceStealPolicy::{StealOldest, StealQuietest, RejectNew}`。
  - **統合 BGM スロット ＆ `ChiptuneChannelMask` 非破壊ダッキング**：`ChiptuneSynth` の位相・エンベロープ進行を止めずに出力のみ一時ミュートし、効果音終了時に位相ズレゼロで自動復帰。任意フレーム数での分割描画 0 ULP 不変性を保証。
  - **Lock-Free SPSC コマンドチャネル（`MixerCommandQueue` / `MixerCommandSender`）**：`#![forbid(unsafe_code)]`・Mutex ゼロ・送受信時ヒープ確保ゼロの固定長 `AtomicU64` パケット SPSC リングバッファ。
  - **マスターバス保護**：ステレオリンク包絡線ピークリミッタ（`MasterLimiter`）、ソフトクリッパ（`SoftClipMode::{Bypass, PolynomialCubic, Tanh}`）、および安全弁 3 サニタイズ。
  - **`AudioOutputStream` 直結供給 ＆ `.wav` 書き出し**：`render_frames_to_stream`, `fill_stream`, `fill_stream_up_to`, `encode_mixer_wav_*`, `write_mixer_wav_*_file`。

## 継承機能（v0.0.1〜v0.0.6）

- **汎用シンセサイザ DSP 基盤（`dotrs-audio-synth` 拡張）**
  - `dotrs::System::MathF`（3 環境 0 ULP 決定論演算）を用いた **6 種汎用オシレータ波形**（`Sine`・`Saw`・連続可変デューティ `VariablePulse`・連続三角波 `Triangle`・決定論 `WhiteNoise`・Paul Kellet 7 段 1/f `PinkNoise`、`PolyBlep` / `Raw` 切替対応）。
  - **ADSR エンベロープ**（サンプルカウント基準、`Linear` / `Exponential` カーブ、ワンショット自動保持 `sustain_hold_secs`、クリック防止リトリガ）。
  - **LFO ＆ ピッチ変調**（遅延・フェードイン付き LFO、ビブラート／トレモロ／PWM、リアルタイムピッチベンド、ピッチスイープ＆ステップジャンプ）。
  - **Biquad フィルタ**（RBJ Audio EQ Cookbook 準拠の `LowPass` / `HighPass` / `BandPass` / `Bypass`、Direct Form II Transposed、サブノーマル・異常値保護内蔵）。
  - **`SynthVoice` ＆ マルチボイス `GeneralSynth`**（事前確保・レンダー中ヒープ確保ゼロ、`SynthSource` 共通トレイト経由で `AudioOutputStream` と `.wav` 書き出しへ直結）。
- **ゲーム非依存の汎用パラメトリック SE パッチ生成器**
  - 音響信号アルケタイプ 8 種（`Blip`, `Chime`, `SweepUp`, `SweepDown`, `Laser`, `Impact`, `NoiseBurst`, `Alert`）による `SfxPatchBuilder` および決定論的シード生成・変異器 `SfxGenerator`。
  - `render_sfx_mono` / `render_sfx_interleaved` / `AudioOutputStream::write_sfx_oneshot` / `encode_sfx_wav_*` / `write_sfx_wav_*_file` を提供。

## 継承機能（v0.0.1〜v0.0.5）

- **ファミコン風 4 系統ボイス ＋ 5ch `ChiptuneSynth`（v0.0.5）**
  - PAL・`dotrs-audio-core` 非依存の Stage 1 独立クレート（`#![forbid(unsafe_code)]`・OS 分岐ゼロ・並列ビルド維持）。
  - 周波数（`f32` Hz）・MIDI ノート・セント偏差・音名定数（`Note::C2`〜`Note::C7`）を `dotrs::System::MathF` で 3 環境 0 ULP 決定論変換。
  - **4 系統ボイス**：`PulseVoice`（4 種デューティ比・スイープ・エンベロープ・`RawSteps` / `PolyBlep`）、`TriangleVoice`（4-bit 32 ステップ階段波形・脱クリック位相保持消音）、`NoiseVoice`（15-bit LFSR 長短周期・NTSC 16 段周期＆Hz 指定）、`DpcmVoice`（1-bit デルタ変調再生 ＆ `encode_dpcm_1bit` 手続き波形変換）。
  - **5ch `ChiptuneSynth`**：`MixMode::AuthenticNonlinear`（2A03 非線形 DAC 近似＋90Hz DC ブロッカ）と `MixMode::LinearClean`（個別ゲイン・ステレオパン線形合成）を切替可能。レンダー中ヒープ確保ゼロ。
- **スピーカー直結ストリーミング ＆ `.wav` 一発書き出し**
  - `AudioOutputStream::render_synth_frames` / `fill_from_synth` により、ヒープ確保ゼロの固定長スタックチャンク経由でリングバッファへ直送。
  - `encode_synth_wav_pcm16` / `encode_synth_wav_f32` / `write_synth_wav_pcm16_file` / `write_synth_wav_f32_file` により、`AudioQuota` 事前検証付きで直接 `.wav` を生成・保存。

## 継承機能（v0.0.1〜v0.0.4）

- **Linux ALSA 2 段再生バックエンド（`-lasound` 非リンク・自動フォールバック）**
  - **Tier 1（`ActiveBackend::AlsaLib`）**：実行時に `libasound.so.2` を `dlopen` / `dlsym` で動的ロード（`snd_pcm_close` 完了後に `dlclose` する RAII 寿命保護・`alloca` 不使用・C 可変長引数コールバック不使用）。コンパイル時 `-lasound` リンクはゼロ。
  - **Tier 2（`ActiveBackend::AlsaIoctl`）**：`libasound.so.2` 不在・シンボル不足・デバイスオープン失敗時に、`/dev/snd/pcmC*D*p` カーネル `ioctl` 直結ドライバへ自動退避（段階的 `HW_REFINE` → `HW_PARAMS` → `PREPARE`・`SNDRV_PCM_IOCTL_WRITEI_FRAMES`）。
  - `DriveMode::EventAsync`（`poll` イベント駆動）と `DriveMode::Polling`（周期ポーリング＋`eventfd` 即時制御起床）、`pause()` / `resume()`、XRUN/サスペンド復帰、切断時安全退避に対応。
- **`LinuxBackendPolicy` 全 4 モード完成 ＆ `ActiveBackend` 実効照会 API**
  - `PulseThenAlsa`（既定）/ `AlsaThenPulse` / `PulseSocketOnly` / `AlsaOnly` の全 4 モードを Linux 側で完全実装。
  - OS 非依存の `ActiveBackend::{Null, Memory, Wasapi, PulseSocket, AlsaLib, AlsaIoctl}` および `AudioOutputStream::active_backend(&self)` により、フォールバック後の実効バックエンドを型安全に確認可能。
- **Linux PulseAudio UNIX ソケット直結再生バックエンド（`-lpulse` 非リンク・PipeWire / PulseAudio / WSLg 対応）**
  - `libpulse` / `libasound` を一切リンクせず、`AF_UNIX` ドメインソケット上のネイティブバイナリプロトコル（v16・SHM/memfd 無効）で直接通信。glibc では `libc.so.6` のみ、musl では `libc.musl-x86_64.so.1` のみを維持。
  - `$PULSE_SERVER`（`{machine-id}` / `unix:` / 絶対パス、TCP 拒否）および既定探索順（`$XDG_RUNTIME_DIR/pulse/native` → `/run/user/<euid>/pulse/native` → `/mnt/wslg/PulseServer` → `/run/pulse/native` → `/var/run/pulse/native`）で自動検出。
  - `MSG_NOSIGNAL` による `SIGPIPE` 抑止、`SCM_CREDENTIALS` 同梱初回認証、Cookie 探索（不在時はゼロ埋め 256 バイト）。
  - `DriveMode::EventAsync`（`poll` イベント駆動）と `DriveMode::Polling`（周期ポーリング＋`eventfd` 即時制御起床）、`OpCorkPlaybackStream` 連動の `pause()` / `resume()`、切断時安全退避（`ReturnError` / `FallbackToNull`）に対応。
- **Windows WASAPI 共有モード再生バックエンド（`ole32.dll` 最小 COM 直結）**
  - `CoInitializeEx` から全 COM 生成・レンダーループ・`Stop()`・`Release()`・`CoUninitialize()` までを専用ワーカースレッド内へ完全隔離し、呼び出し元スレッドの COM アパートメントを汚染しません。
  - `DriveMode::EventAsync`（`AUDCLNT_STREAMFLAGS_EVENTCALLBACK` ＋ `WaitForMultipleObjects`）と `DriveMode::Polling`（`WaitForSingleObject` 周期待機＋即時制御応答）の両駆動モードに対応。
  - `WAVEFORMATEX` / `WAVEFORMATEXTENSIBLE`（18 バイト／40 バイト非アライン安全解析）から OS ミキサー要求形式（32-bit IEEE Float / 16-bit LPCM / 24-bit Packed LPCM / 32-bit LPCM）を自動判別・変換。
- **バックエンド実装照会 `const fn` 群（OS 条件分岐ゼロで照会可能）**
  - `is_native_output_implemented()`：Windows / Linux で `true`
  - `is_wasapi_output_implemented()`：Windows で `true`
  - `is_pulse_output_implemented()`：Linux で `true`
  - `is_alsa_output_implemented()`：Linux で `true`
- **Thick Safe Core / Thin PAL アーキテクチャ**
  - OS 依存コードおよび `#[cfg(windows)]` / `#[cfg(target_os = "linux")]` は `crates/dotrs-audio-pal` 1 クレートのみに隔離。
  - `crates/dotrs-audio-core`、`crates/dotrs-audio`、`tests/link-probe`、`tests/suite`、`tests/runner` の全クレートで `#![forbid(unsafe_code)]`・OS 条件分岐ゼロ・完全 Panic-Free・直接添字ゼロを徹底。
  - Stage 1（`dotrs-audio-pal` と `dotrs-audio-core`）は相互非依存で並列ビルド可能な DAG 構成。
- **アプリ側に OS 分岐を書かせない 2 層オプション設計**
  - `AudioOutputOptions`（共通設定）＋ `WindowsOutputOptions` / `LinuxOutputOptions`（OS 別設定）を全 OS で常時コンパイル可能。
  - `effective_windows_drive_mode()` / `effective_linux_drive_mode()` で実効駆動モードを解決。
- **標準内蔵のオーディオ安全弁 4 点**
  1. フォーマット自動吸収（チャンネルマッパ ＆ 64-bit Q32.32 固定小数点位相＋ `MathF::fma` ストリーミング補間リサンプラ）
  2. 枯渇時脱クリック減衰器（直前フレーム値からの滑らかな減衰・`+0.0` 着地・`underrun_frames()` / 水位照会）
  3. `NaN` / `±Inf` 無音化・`[-1.0, 1.0]` クランプ・`-0.0 -> +0.0` 正規化
  4. デバイス不在・切断時の非パニック安全遷移（`ReturnError` / `FallbackToNull`、ただし `ShareMode::Exclusive` 等の設定エラーは常に `Err` を返却）
- **Safe Lock-Free SPSC `PcmRingBuffer`**
  - 2ch 専用 `Box<[AtomicU64]>` パック経路および 1ch/マルチチャンネル用 `Box<[AtomicU32]>` 経路によるロックフリー・送受信時ヒープ確保ゼロ・境界パニックゼロ設計。
- **最小非圧縮 PCM `.wav` 書き出しヘルパー**
  - 16-bit LPCM（`0x0001`）および 32-bit IEEE Float（`0x0003`、`fact` チャンク付き）をバイト列生成・ファイル書き出し（`AudioQuota` 上限検証・サニタイズ付き）。

## 使用例（Panic-Free / 添字ゼロ）

```rust
use dotrs_audio::{
    AudioError, AudioOutputOptions, AudioOutputStream, AudioQuota, ChiptuneSynth, GateLength,
    IntoAudioError, LinuxBackendPolicy, LinuxOutputOptions, Note, OutputTarget, Pitch, PulseDuty,
    ShareMode, WindowsBackend, WindowsOutputOptions, encode_synth_wav_pcm16,
};

pub fn render_chiptune_demo() -> Result<alloc::vec::Vec<u8>, AudioError> {
    let mut synth = ChiptuneSynth::create(44_100, 1).map_err(IntoAudioError::into_audio_error)?;
    synth.pulse1_mut().set_duty(PulseDuty::Duty25);
    synth
        .pulse1_mut()
        .note_on(Pitch::note(Note::A4), GateLength::Seconds(0.1))
        .map_err(IntoAudioError::into_audio_error)?;

    let options = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_target(OutputTarget::Memory)
        .with_simulated_device_format(48_000, 2)
        .with_windows(
            WindowsOutputOptions::new()
                .with_backend(WindowsBackend::Wasapi)
                .with_share_mode(ShareMode::Shared),
        )
        .with_linux(LinuxOutputOptions::new().with_backend(LinuxBackendPolicy::AlsaThenPulse));

    let mut stream = AudioOutputStream::create(&options)?;
    let _filled = stream.fill_from_synth(&mut synth, 1_024)?;
    let _rendered = stream.pump_device_frames(256)?;

    let quota = AudioQuota::new();
    encode_synth_wav_pcm16(&mut synth, 4_410, &quota)
}
```

### アセットレス MML BGM ＋ SE 自動ダッキング例（v0.0.8）

```rust
use dotrs_audio::{
    AudioError, AudioMixer, AudioMixerOptions, ChiptuneChannelMask, MixerBus, SequencerLoopMode,
    SfxArchetype, VoicePlayParams,
};

pub fn render_bgm_with_ducking() -> Result<[f32; 512], AudioError> {
    let mut mixer = AudioMixer::create(&AudioMixerOptions::new().with_sample_rate(48_000))?;
    let bgm = "P1: t150 @d1 v12 o5 l8 c $ e g > c < g\nP2: @d2 v10 o4 l4 c $ g";
    mixer.play_bgm_mml(bgm, SequencerLoopMode::Infinite)?;
    mixer.set_bgm_tempo_scale(1.15f32);
    let _ = mixer.play_archetype_sfx(
        SfxArchetype::Chime,
        0x2026_0008,
        VoicePlayParams::new()
            .with_bus(MixerBus::Sfx)
            .with_chiptune_duck(ChiptuneChannelMask::PULSE2),
    );
    let mut out = [0.0f32; 512];
    let _ = mixer.render_interleaved(&mut out)?;
    Ok(out)
}
```

### 低水準録音ストリーム（Memory バックエンド・自動リサンプル）例（v0.0.9）

```rust
use dotrs_audio::{
    AudioCaptureOptions, AudioCaptureStream, AudioError, CaptureMode, CaptureTarget, DriveMode,
    LinuxBackendPolicy, LinuxCaptureOptions, ShareMode, WindowsBackend, WindowsCaptureOptions,
};

pub fn capture_demo(device_stereo_48k: &[f32]) -> Result<alloc::vec::Vec<f32>, AudioError> {
    let opts = AudioCaptureOptions::new()
        .with_sample_rate(16_000)
        .with_channels(1)
        .with_target(CaptureTarget::Memory)
        .with_capture_mode(CaptureMode::Loopback)
        .with_drive_mode(DriveMode::EventAsync)
        .with_simulated_device_format(48_000, 2)
        .with_windows(
            WindowsCaptureOptions::new()
                .with_backend(WindowsBackend::Wasapi)
                .with_share_mode(ShareMode::Shared),
        )
        .with_linux(
            LinuxCaptureOptions::new()
                .with_backend(LinuxBackendPolicy::PulseThenAlsa)
                .with_drive_mode_override(DriveMode::Polling),
        );

    let mut stream = AudioCaptureStream::create(&opts)?;
    let injected_frames = stream.inject_memory_device_frames_f32(device_stereo_48k)?;
    let _processed = stream.pump_device_frames(injected_frames)?;
    let mut mono_16k = alloc::vec![0.0f32; stream.available_read_frames()];
    let _read = stream.read_frames_f32(&mut mono_16k)?;
    Ok(mono_16k)
}
```

### Windows WASAPI システム出力ループバック録音例（v0.0.10）

```rust
use dotrs_audio::{
    AudioCaptureOptions, AudioCaptureStream, AudioError, CaptureMode, CaptureTarget,
    DeviceFallbackPolicy, DriveMode, ShareMode, WindowsBackend, WindowsCaptureOptions,
};

pub fn capture_loopback_nonblocking() -> Result<alloc::vec::Vec<f32>, AudioError> {
    let opts = AudioCaptureOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_target(CaptureTarget::Hardware)
        .with_capture_mode(CaptureMode::Loopback)
        .with_drive_mode(DriveMode::EventAsync)
        .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull)
        .with_windows(
            WindowsCaptureOptions::new()
                .with_backend(WindowsBackend::Wasapi)
                .with_share_mode(ShareMode::Shared),
        );

    let mut stream = AudioCaptureStream::create(&opts)?;
    let frames = stream.available_read_frames().min(256);
    let mut out = alloc::vec![0.0f32; frames.saturating_mul(2)];
    let _read = stream.read_frames_f32(&mut out)?;
    stream.close();
    Ok(out)
}
```

### Linux PulseAudio / ALSA 録音バックエンド選択例（v0.0.11）

```rust
use dotrs_audio::{
    AudioCaptureOptions, AudioCaptureStream, AudioError, CaptureMode, CaptureTarget,
    DeviceFallbackPolicy, DriveMode, LinuxBackendPolicy, LinuxCaptureOptions,
};

pub fn capture_linux_loopback() -> Result<alloc::vec::Vec<f32>, AudioError> {
    let opts = AudioCaptureOptions::new()
        .with_sample_rate(16_000)
        .with_channels(1)
        .with_target(CaptureTarget::Hardware)
        .with_capture_mode(CaptureMode::Loopback)
        .with_drive_mode(DriveMode::EventAsync)
        .with_fallback_policy(DeviceFallbackPolicy::FallbackToNull)
        .with_linux(
            LinuxCaptureOptions::new()
                .with_backend(LinuxBackendPolicy::AlsaThenPulse)
                .with_drive_mode_override(DriveMode::EventAsync),
        );

    let mut stream = AudioCaptureStream::create(&opts)?;
    let frames = stream.available_read_frames().min(256);
    let mut out = alloc::vec![0.0f32; frames];
    let _read = stream.read_frames_f32(&mut out)?;
    stream.close();
    Ok(out)
}
```

### デバイス列挙・明示選択・自動再接続例（v0.0.12）

```rust
use dotrs_audio::{
    AudioError, AudioOutputOptions, AudioOutputStream, DeviceSelector, OutputTarget,
    ReconnectPolicy, ShareMode, WindowsOutputOptions, enumerate_output_devices,
};

pub fn open_usb_or_default_exclusive() -> Result<AudioOutputStream, AudioError> {
    let _devices = enumerate_output_devices()?;
    let selector = DeviceSelector::create_by_name("usb")?;
    let policy = ReconnectPolicy::same_or_default()
        .with_max_attempts(5)
        .with_retry_interval_ms(200);
    let opts = AudioOutputOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_target(OutputTarget::Hardware)
        .with_device(selector)
        .with_reconnect_policy(policy)
        .with_windows(
            WindowsOutputOptions::new()
                .with_share_mode(ShareMode::Exclusive)
                .with_exclusive_period_micros(10_000)
                .with_exclusive_fallback_to_shared(true),
        );
    AudioOutputStream::create(&opts)
}
```

### コーデック自動判別・WAV / Wave64 / RF64 双方向変換例（v0.1.0）

```rust
use dotrs_audio::codec::{
    CodecQuota, WavContainerMode, WavEncodeOptions, WaveSampleEncoding, decode_bytes_to_f32,
    encode_wav_bytes_f32, probe_container,
};

pub fn roundtrip_auto_rf64(samples: &[f32]) -> Result<alloc::vec::Vec<f32>, dotrs_audio::AudioError> {
    let opts = WavEncodeOptions::new(48_000, 2, WaveSampleEncoding::LpcmI24Le)
        .with_container_mode(WavContainerMode::AutoRf64);
    let encoded = encode_wav_bytes_f32(samples, &opts)
        .map_err(dotrs_audio::codec::map_codec_error)?;
    let _fmt = probe_container(&encoded);
    let quota = CodecQuota::new();
    let (_info, decoded) =
        decode_bytes_to_f32(&encoded, &quota).map_err(dotrs_audio::codec::map_codec_error)?;
    Ok(decoded)
}
```

### AIFF / AIFF-C・AU / SND 双方向変換例（v0.1.1）

```rust
use dotrs_audio::codec::{
    AiffEncodeOptions, AiffSampleEncoding, AuEncodeOptions, AuSampleEncoding, CodecQuota,
    decode_bytes_to_f32, encode_aiff_bytes_f32, encode_au_bytes_f32,
};

pub fn roundtrip_aiff_and_au(samples: &[f32]) -> Result<(usize, usize), dotrs_audio::AudioError> {
    let quota = CodecQuota::new();
    let aiff_opts = AiffEncodeOptions::new(48_000, 2, AiffSampleEncoding::Ima4Adpcm);
    let aiff_bytes = encode_aiff_bytes_f32(samples, &aiff_opts)
        .map_err(dotrs_audio::codec::map_codec_error)?;
    let (_, aiff_dec) = decode_bytes_to_f32(&aiff_bytes, &quota)
        .map_err(dotrs_audio::codec::map_codec_error)?;

    let au_opts = AuEncodeOptions::new(16_000, 1, AuSampleEncoding::G711MuLaw)
        .with_annotation("dotrs-audio demo");
    let au_bytes = encode_au_bytes_f32(samples, &au_opts)
        .map_err(dotrs_audio::codec::map_codec_error)?;
    let (_, au_dec) = decode_bytes_to_f32(&au_bytes, &quota)
        .map_err(dotrs_audio::codec::map_codec_error)?;
    Ok((aiff_dec.len(), au_dec.len()))
}
```

### QOA（Quite OK Audio）双方向変換・シーク例（v0.1.2）

```rust
use dotrs_audio::codec::{
    AudioDecoder, CodecQuota, QoaEncodeOptions, decode_bytes_to_i16, encode_qoa_bytes_with_options,
    open_decoder_from_bytes,
};

pub fn roundtrip_qoa(samples: &[f32]) -> Result<usize, dotrs_audio::AudioError> {
    let opts = QoaEncodeOptions::new(48_000, 2);
    let qoa_bytes = encode_qoa_bytes_with_options(samples, &opts)?;
    let quota = CodecQuota::new();
    let (_info, decoded) =
        decode_bytes_to_i16(&qoa_bytes, &quota).map_err(dotrs_audio::codec::map_codec_error)?;
    let mut dec =
        open_decoder_from_bytes(&qoa_bytes, &quota).map_err(dotrs_audio::codec::map_codec_error)?;
    let _ = dec
        .seek_to_frame(0)
        .map_err(dotrs_audio::codec::map_codec_error)?;
    Ok(decoded.len())
}
```

### FLAC（RFC 9639）可逆エンコード・デコード・シーク例（v0.1.4）

```rust
use dotrs_audio::codec::{
    AudioDecoder, CodecQuota, FlacCompressionLevel, FlacDecodeOptions, FlacDecoder,
    FlacEncodeOptions, FlacStereoMode, SliceReader, decode_flac_i32, encode_flac_i32,
};

pub fn roundtrip_lossless_flac(raw_i32: &[i32]) -> Result<usize, dotrs_audio::codec::CodecError> {
    let enc_opts = FlacEncodeOptions::new()
        .with_sample_rate(48_000)
        .with_channels(2)
        .with_bits_per_sample(24)
        .with_compression_level(FlacCompressionLevel::Level5)
        .with_stereo_mode(FlacStereoMode::Adaptive)
        .with_seek_table(8, 4_096)
        .with_vorbis_comment("TITLE", "demo")
        .with_verify(true);
    let flac_bytes = encode_flac_i32(raw_i32, &enc_opts)?;
    let quota = CodecQuota::new();
    let (_info, raw_samples) = decode_flac_i32(&flac_bytes, &quota)?;
    let dec_opts = FlacDecodeOptions::new().with_verify_md5(true).with_quota(quota);
    let mut dec = FlacDecoder::open_seekable(SliceReader::new(&flac_bytes), &dec_opts)?;
    let _ = dec.seek_to_frame(0)?;
    Ok(raw_samples.len())
}
```

### Ogg（RFC 3533）マルチプレクス・デマルチプレクス・Granule 二分探索シーク例（v0.1.5）

```rust
use dotrs_audio::codec::{
    CodecError, OggDemuxOptions, OggDemuxer, OggMuxOptions, SliceReader, mux_ogg_bytes,
    probe_ogg_bytes,
};

pub fn roundtrip_ogg_container(bos_opus_head: &[u8]) -> Result<usize, CodecError> {
    let mux_opts = OggMuxOptions::new().with_stream_serial(1);
    let headers: [&[u8]; 1] = [b"OpusTags"];
    let packets: [(&[u8], i64); 2] = [(b"pkt0", 960), (b"pkt1", 1_920)];
    let ogg_bytes = mux_ogg_bytes(bos_opus_head, &headers, &packets, &mux_opts)?;
    let demux_opts = OggDemuxOptions::new();
    let _bos_info = probe_ogg_bytes(&ogg_bytes, demux_opts.quota())?;
    let mut demux = OggDemuxer::open(SliceReader::new(&ogg_bytes), demux_opts)?;
    let _total = demux.total_granules()?;
    let _seek = demux.seek_to_granule(1_920, 0)?;
    let mut count = 0usize;
    while let Some(_pkt) = demux.next_packet()? {
        count = count.saturating_add(1);
    }
    Ok(count)
}
```

### MP3 Layer III デコード・ギャップレス解析・0 ULP シーク例（v0.1.7）

```rust
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    AudioDecoder, Mp3DecodeOptions, Mp3Decoder, SliceReader, decode_mp3_bytes_with_gapless,
};

pub fn decode_mp3_gapless_demo(mp3_bytes: &[u8]) -> Result<(u16, u16), dotrs_audio::AudioError> {
    let aq = AudioQuota::new();
    let (_info, gapless, _pcm) = decode_mp3_bytes_with_gapless(mp3_bytes, true, &aq)?;
    let opts = Mp3DecodeOptions::new().with_gapless_trim(true);
    let mut dec = Mp3Decoder::open_with_options(SliceReader::new(mp3_bytes), &opts)
        .map_err(dotrs_audio::codec::map_codec_error)?;
    let _ = dec
        .seek_to_frame(0)
        .map_err(dotrs_audio::codec::map_codec_error)?;
    Ok((gapless.encoder_delay, gapless.encoder_padding))
}
```

### Ogg Vorbis I デコード・ループタグ解析・サンプル精度シーク例（v0.1.6）

```rust
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    AudioDecoder, CodecQuota, SliceReader, VorbisDecoder, decode_vorbis_bytes_with_loop,
};

pub fn decode_vorbis_with_loop_demo(ogg_bytes: &[u8]) -> Result<Option<(u64, u64)>, dotrs_audio::AudioError> {
    let aq = AudioQuota::new();
    let (info, loop_info, _pcm) = decode_vorbis_bytes_with_loop(ogg_bytes, &aq)?;
    let mut dec = VorbisDecoder::open_with_quota(SliceReader::new(ogg_bytes), CodecQuota::new())
        .map_err(dotrs_audio::codec::map_codec_error)?;
    if let Some(li) = loop_info {
        let _ = dec
            .seek_to_frame(li.start_frame)
            .map_err(dotrs_audio::codec::map_codec_error)?;
        return Ok(info.total_frames.and_then(|total| li.resolve_for_total_frames(total)));
    }
    Ok(None)
}
```

### Opus（RFC 6716 / RFC 7845）Ogg Opus デコード・PLC / FEC 例（v0.1.8）

```rust
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    AudioDecoder, CodecQuota, OpusDecoder, OpusPacketDecoder, SliceReader,
    decode_opus_bytes_with_loop,
};

pub fn decode_opus_demo(opus_ogg: &[u8]) -> Result<(Option<u64>, usize), dotrs_audio::AudioError> {
    let aq = AudioQuota::new();
    let (info, loop_info, pcm) = decode_opus_bytes_with_loop(opus_ogg, &aq)?;
    let mut dec = OpusDecoder::open_with_quota(SliceReader::new(opus_ogg), CodecQuota::new())
        .map_err(dotrs_audio::codec::map_codec_error)?;
    if let Some(li) = loop_info {
        let _ = dec
            .seek_to_frame(li.start_frame)
            .map_err(dotrs_audio::codec::map_codec_error)?;
    }
    let mut pkt_dec =
        OpusPacketDecoder::create_48k(2).map_err(dotrs_audio::codec::map_codec_error)?;
    let mut concealed = [0.0f32; 1_920];
    let _ = pkt_dec
        .conceal_packet_f32(960, &mut concealed)
        .map_err(dotrs_audio::codec::map_codec_error)?;
    Ok((info.total_frames, pcm.len()))
}
```

### Opus / Ogg Opus エンコード・ギャップレス往復例（v0.1.9）

```rust
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    OggOpusEncodeOptions, OpusApplication, OpusBitrateMode, OpusEncodeOptions,
    decode_opus_bytes_with_loop, encode_opus_bytes_with_options,
};

pub fn roundtrip_opus_ogg(pcm_48k: &[f32]) -> Result<usize, dotrs_audio::AudioError> {
    let aq = AudioQuota::new();
    let pkt_opts = OpusEncodeOptions::new()
        .with_application(OpusApplication::Audio)
        .with_bitrate_mode(OpusBitrateMode::Cvbr)
        .with_bitrate_bps(96_000);
    let opts = OggOpusEncodeOptions::new()
        .with_packet_options(pkt_opts)
        .with_loop_start(480)
        .with_loop_length(1_920);
    let ogg = encode_opus_bytes_with_options(pcm_48k, 48_000, 2, &opts, &aq)?;
    let (_info, _loop_info, decoded) = decode_opus_bytes_with_loop(&ogg, &aq)?;
    Ok(decoded.len())
}
```

### Ogg Vorbis I エンコード・ギャップレス往復・ループタグ例（v0.1.10）

```rust
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    VorbisBlockMode, VorbisEncodeOptions, decode_vorbis_bytes_with_loop,
    encode_vorbis_bytes_with_options,
};

pub fn roundtrip_vorbis_ogg(pcm_48k: &[f32]) -> Result<usize, dotrs_audio::AudioError> {
    let aq = AudioQuota::new();
    let opts = VorbisEncodeOptions::new()
        .with_quality(0.5f32)
        .with_block_mode(VorbisBlockMode::Auto)
        .with_comment("TITLE", "demo")
        .with_loop_region(1_024, 4_096);
    let ogg = encode_vorbis_bytes_with_options(pcm_48k, 48_000, 2, &opts, &aq)?;
    let (_info, _loop_info, decoded) = decode_vorbis_bytes_with_loop(&ogg, &aq)?;
    Ok(decoded.len())
}
```

### ALAC（CAF / M4A）可逆ラウンドトリップ・音声トラック抽出例（v0.1.11）

```rust
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    CafEncodeOptions, M4aEncodeOptions, decode_caf_bytes_to_i32, decode_m4a_bytes_to_i32,
    encode_caf_i32_with_options, encode_m4a_i32_with_options, probe_m4a_bytes_with_quota,
};

pub fn roundtrip_alac_caf_and_m4a(
    raw_24bit_stereo: &[i32],
) -> Result<(usize, usize, usize), dotrs_audio::AudioError> {
    let aq = AudioQuota::new();
    let caf_opts = CafEncodeOptions::new(48_000, 2).with_alac_bit_depth(24);
    let caf = encode_caf_i32_with_options(raw_24bit_stereo, &caf_opts)?;
    let (_, caf_dec) = decode_caf_bytes_to_i32(&caf, &aq)?;

    let m4a_opts = M4aEncodeOptions::new(48_000, 2).with_bit_depth(24);
    let m4a = encode_m4a_i32_with_options(raw_24bit_stereo, &m4a_opts)?;
    let tracks = probe_m4a_bytes_with_quota(&m4a, &aq)?;
    let (_, m4a_dec) = decode_m4a_bytes_to_i32(&m4a, &aq)?;
    Ok((tracks.len(), caf_dec.len(), m4a_dec.len()))
}
```

### WavPack（`.wv` / `.wvc`）可逆・ハイブリッド往復例（v0.1.12）

```rust
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    WavPackEncodeMode, WavPackEncodeOptions, decode_wavpack_bytes_with_correction_to_i32,
    encode_wavpack_hybrid_pair_i32_with_options,
};

pub fn roundtrip_wavpack_hybrid(raw_24bit_stereo: &[i32]) -> Result<usize, dotrs_audio::AudioError> {
    let aq = AudioQuota::new();
    let opts = WavPackEncodeOptions::new(48_000, 2)
        .with_bits_per_sample(24)
        .with_mode(WavPackEncodeMode::hybrid_bps(4.0, true));
    let (wv, wvc) = encode_wavpack_hybrid_pair_i32_with_options(raw_24bit_stereo, &opts)?;
    let (_info, restored) = decode_wavpack_bytes_with_correction_to_i32(&wv, &wvc, &aq)?;
    Ok(restored.len())
}
```

### SMF（`.mid`）内蔵シンセレンダリング・WAV 書き出し例（v0.1.12）

```rust
use dotrs_audio::AudioQuota;
use dotrs_audio::codec::{
    SmfDecodeOptions, SmfTimbreProfile, encode_smf_to_wav_pcm16, render_smf_bytes_with_options,
};

pub fn render_midi_without_sf2(mid_bytes: &[u8]) -> Result<(usize, usize), dotrs_audio::AudioError> {
    let aq = AudioQuota::new();
    let opts = SmfDecodeOptions::new()
        .with_sample_rate(48_000)
        .with_timbre_profile(SmfTimbreProfile::ChiptuneNes);
    let (_info, pcm) = render_smf_bytes_with_options(mid_bytes, &opts)?;
    let wav = encode_smf_to_wav_pcm16(mid_bytes, &opts, &aq)?;
    Ok((pcm.len(), wav.len()))
}
```

## 検証・監査コマンド

Windows MSVC・WSL `dotrs-debian`（glibc）・WSL `dotrs-alpine`（musl）の全 3 環境で、3 フェーズ秒数計測・禁止 8 ライブラリ非リンク機械監査（Windows は `KERNEL32.dll` / `ole32.dll` のみ、Debian は `libc.so.6` のみ、Alpine は `libc.musl-x86_64.so.1` のみ許可）・ソースコード機械品質監査を一括実行します。

```sh
cargo test-all
```

## デュアルライセンス（`MITNC-1.0 OR Commercial`）

本ソフトウェアは **MIT + NO CLAUDE License (MITNC-1.0)**（`LICENSE-MITNC`）と **個別商用ライセンス**（`LICENSE-COMMERCIAL`）の選択制デュアルライセンスで提供されます（標準 MIT ライセンスではありません）。詳細は `LICENSE`・`LICENSE-MITNC`・`LICENSE-COMMERCIAL` を参照してください。

- 商用ライセンスに関するお問い合わせ窓口:
  - リポジトリ: https://github.com/fsharper187/dotrs-audio
  - オーナーアカウント: https://github.com/fsharper187

## 外部 Pull Request 非受付方針

単独著作権保持およびサプライチェーン安全性維持のため、本リポジトリでは **外部からの Pull Request（コードおよび文書の提出）を一切受け付けておりません**。

## 商標免責

本プロジェクトは独立した個人の研究開発プロジェクトであり、以下の各社および製品とは一切関係ありません。

- Microsoft Corporation（`.NET`, `C#`, `Windows`, `WASAPI` 等の名称は各社の商標または登録商標です）
- Google LLC（`Gemini` 等の名称は同社の商標または登録商標です）
- Anthropic, PBC（`Claude` 等の名称は同社の商標または登録商標です）
