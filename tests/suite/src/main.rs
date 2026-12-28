#![no_std]
#![no_main]
#![forbid(unsafe_code)]
#![windows_subsystem = "console"]

extern crate alloc;

mod test_alsa;
mod test_capture;
mod test_capture_safety;
mod test_codec_aiff;
mod test_codec_alac_caf;
mod test_codec_alac_core;
mod test_codec_alac_m4a;
mod test_codec_alac_registry;
mod test_codec_au;
mod test_codec_flac;
mod test_codec_flac_enc;
mod test_codec_flac_enc_ext;
mod test_codec_flac_ext;
mod test_codec_flac_vectors;
mod test_codec_foundation;
mod test_codec_mp3_builder;
mod test_codec_mp3_core;
mod test_codec_mp3_dsp;
mod test_codec_mp3_stream;
mod test_codec_ogg;
mod test_codec_ogg_seek;
mod test_codec_opus_builder;
mod test_codec_opus_core;
mod test_codec_opus_dsp;
mod test_codec_opus_enc_core;
mod test_codec_opus_enc_stream;
mod test_codec_opus_stream;
mod test_codec_qoa;
mod test_codec_rf64_w64;
mod test_codec_smf_parser;
mod test_codec_smf_synth;
mod test_codec_v0112_registry;
mod test_codec_vorbis_core;
mod test_codec_vorbis_enc_core;
mod test_codec_vorbis_enc_stream;
mod test_codec_vorbis_math;
mod test_codec_vorbis_stream;
mod test_codec_vorbis_synth;
mod test_codec_wav_comp;
mod test_codec_wav_pcm;
mod test_codec_wavpack_core;
mod test_codec_wavpack_hybrid;
mod test_devices;
mod test_exclusive;
mod test_linux_capture;
mod test_mixer_core;
mod test_mixer_stream;
mod test_mml_sequencer;
mod test_options;
mod test_pulse;
mod test_reconnect;
mod test_ring;
mod test_safety_stream;
mod test_sequencer_mixer;
mod test_sfx_general;
mod test_synth_dsp;
mod test_synth_stream;
mod test_synth_voices;
mod test_wasapi;
mod test_wasapi_capture;
mod test_wav;

use alloc::format;
use alloc::string::String;
use dotrs::System::Console;

type TestFn = fn() -> Result<(), String>;

const TEST_CASES: &[(&str, TestFn)] = &[
    (
        "2層オプション既定値・OS別ポリシー併記・駆動モード上書き",
        test_options::test_two_layer_options,
    ),
    (
        "クォータ検証・不正レート/チャンネル/バッファ長拒否",
        test_options::test_quota_and_invalid_inputs,
    ),
    (
        "PcmRingBuffer 1ch/2ch/4ch ラップアラウンド・境界・水位照会",
        test_ring::test_ring_single_thread_modes,
    ),
    (
        "PcmRingBuffer SPSC マルチスレッド 50,000 フレーム連続送受信",
        test_ring::test_ring_multithread_spsc,
    ),
    (
        "安全弁1: 44.1kHz/1ch -> 48kHz/2ch 決定論変換と固定ダイジェスト",
        test_safety_stream::test_resampler_up_and_channel_map,
    ),
    (
        "安全弁1: 48kHz/2ch -> 44.1kHz/1ch 逆変換決定論ダイジェスト",
        test_safety_stream::test_resampler_down_and_mixdown,
    ),
    (
        "安全弁2: 枯渇時脱クリック単調減衰とアンダーラン計測",
        test_safety_stream::test_declick_underrun_decay,
    ),
    (
        "安全弁3: NaN/Inf/-0.0 無音化と過大振幅クランプ",
        test_safety_stream::test_sanitize_and_clamp,
    ),
    (
        "安全弁4: デバイス不在・切断時の非パニック安全遷移",
        test_safety_stream::test_device_fallback_and_disconnect,
    ),
    (
        "WAV 16-bit LPCM 構造・ヘッダ・量子化・クォータ超過拒否",
        test_wav::test_wav_pcm16_encode_and_quota,
    ),
    (
        "WAV 32-bit IEEE Float 構造・fact チャンク・サニタイズ",
        test_wav::test_wav_f32_encode_and_sanitize,
    ),
    (
        "WAV ファイル書き出し・再読み込み一致・一時領域クリーンアップ",
        test_wav::test_wav_file_roundtrip_tempdir,
    ),
    (
        "WASAPI/PAL ネイティブ実装判定・排他モード拒否・未実装環境退避",
        test_wasapi::test_native_flag_and_exclusive_rejection,
    ),
    (
        "WASAPI EventAsync 共有モード実機駆動・44.1kHz/1ch 自動適合・一時停止/再開",
        test_wasapi::test_wasapi_event_async_and_pause_resume,
    ),
    (
        "WASAPI Polling 駆動（OS 個別上書き）と切断時退避（ReturnError/FallbackToNull）",
        test_wasapi::test_wasapi_polling_and_disconnect_fallback,
    ),
    (
        "PAL バックエンド照会 API・他 OS 固有オプション併記無害性",
        test_pulse::test_backend_flags_and_cross_os_options,
    ),
    (
        "Linux Pulse AlsaOnly デバイス不在 DeviceUnavailable・FallbackToNull 退避",
        test_pulse::test_alsa_only_unimplemented_and_fallback,
    ),
    (
        "Linux Pulse EventAsync 実機駆動・自動適合・Cork 一時停止/再開",
        test_pulse::test_pulse_event_async_and_pause_resume,
    ),
    (
        "Linux Pulse Polling（個別上書き）・AlsaThenPulse・切断退避",
        test_pulse::test_pulse_polling_alsa_fallback_and_disconnect,
    ),
    (
        "ActiveBackend 基本・実装フラグ排他・Windows での AlsaOnly 併記無害性",
        test_alsa::test_active_backend_basics_and_flags,
    ),
    (
        "Linux ALSA AlsaOnly（EventAsync/Polling）実機または不在時安全退避",
        test_alsa::test_alsa_only_event_and_polling,
    ),
    (
        "Linux ALSA AlsaThenPulse 自動フォールバックおよび全ポリシー一貫性",
        test_alsa::test_alsa_then_pulse_and_consistency,
    ),
    (
        "シンセ音階・MIDI 決定論変換と異常パラメータ防御",
        test_synth_voices::test_pitch_and_invalid_params,
    ),
    (
        "PulseVoice デューティ比・PolyBLEP・スイープ・エンベロープ・ゲート",
        test_synth_voices::test_pulse_voice_properties,
    ),
    (
        "TriangleVoice 4-bit 量子化階段と脱クリック位相保持消音",
        test_synth_voices::test_triangle_voice_quantization_and_declick,
    ),
    (
        "NoiseVoice 15-bit LFSR 長短周期と DpcmVoice 変換・クランプ・ループ",
        test_synth_voices::test_noise_and_dpcm_voices,
    ),
    (
        "ChiptuneSynth 5ch 非線形/線形ミキサと 3 環境 0 ULP ダイジェスト",
        test_synth_stream::test_mixer_5ch_and_zero_ulp_digest,
    ),
    (
        "AudioOutputStream スピーカー直結ストリーミング（Memory/Hardware）",
        test_synth_stream::test_stream_direct_synth_and_hardware,
    ),
    (
        "シンセ波形 WAV 一発書き出し・クォータ事前拒否・一時領域削除",
        test_synth_stream::test_synth_wav_export_and_quota,
    ),
    (
        "汎用オシレータ 6 種波形・PolyBLEP・決定論ノイズ・1/f スペクトル",
        test_synth_dsp::test_oscillator_six_waveforms,
    ),
    (
        "ADSR エンベロープ全遷移・0 秒ステージ・早期 note_off・自動保持",
        test_synth_dsp::test_adsr_envelope_transitions,
    ),
    (
        "LFO 遅延/フェードイン・ピッチベンド・ビブラート/トレモロ/PWM",
        test_synth_dsp::test_lfo_and_pitch_bend,
    ),
    (
        "Biquad フィルタ周波数応答 (LP/HP/BP)・Bypass・極限値安定性",
        test_synth_dsp::test_biquad_response_and_stability,
    ),
    (
        "汎用パラメトリック SE 8 種・決定論シード生成/変異・上限安全弁",
        test_sfx_general::test_sfx_archetypes_and_generator,
    ),
    (
        "GeneralSynth ストリーム直結・SE WAV 書き出し・一時領域削除",
        test_sfx_general::test_general_synth_stream_and_wav,
    ),
    (
        "汎用シンセ複合レンダリング 3 環境 0 ULP ダイジェスト一致",
        test_sfx_general::test_general_synth_zero_ulp_digest,
    ),
    (
        "AudioMixer 4バス制御・定電力/線形パン・スムージング脱クリック",
        test_mixer_core::test_mixer_buses_pan_and_smoothing,
    ),
    (
        "AudioMixer 世代付きVoiceHandle・優先度保護・ボイススチール3種",
        test_mixer_core::test_mixer_voice_handle_and_steal_policies,
    ),
    (
        "AudioMixer PcmClip ピッチ可変再生・シームレスループ境界連続性",
        test_mixer_core::test_mixer_pcm_clip_pitch_and_seamless_loop,
    ),
    (
        "AudioMixer ChiptuneChannelMask ダッキング復帰・分割描画0ULP不変性",
        test_mixer_core::test_mixer_chiptune_duck_and_chunk_invariance,
    ),
    (
        "AudioMixer Lock-Free SPSC コマンド並列ストレス・満杯時非ブロック",
        test_mixer_stream::test_mixer_spsc_command_multithread_and_overflow,
    ),
    (
        "AudioMixer MasterLimiter・ソフトクリッパ保護とステレオリンク定位",
        test_mixer_stream::test_mixer_master_limiter_and_soft_clip,
    ),
    (
        "AudioMixer ストリーム直結供給・WAV書き出し・一時領域自動削除",
        test_mixer_stream::test_mixer_stream_direct_and_wav_export,
    ),
    (
        "AudioMixer 複合ステレオレンダリング 3 環境 0 ULP ダイジェスト一致",
        test_mixer_stream::test_mixer_composite_zero_ulp_digest,
    ),
    (
        "MML 文法・連符・脱出/ネストリピート・5ch整列・SongBuilder一致",
        test_mml_sequencer::test_mml_grammar_tuplets_repeats_and_builder,
    ),
    (
        "MML 構文エラー行/列診断・SequencerQuota 全 5 上限防御",
        test_mml_sequencer::test_mml_errors_and_quota_defense,
    ),
    (
        "シーケンサ マスターループ・tempo_scale・分割不変・SynthSequencer",
        test_mml_sequencer::test_sequencer_loop_tempo_scale_and_synth_seq,
    ),
    (
        "ChiptuneSequencer 5ch 複合 MML 3 環境 0 ULP ダイジェスト一致",
        test_mml_sequencer::test_chiptune_sequencer_zero_ulp_digest,
    ),
    (
        "AudioMixer BGM MML シーケンサ・SE ダッキング同期復帰",
        test_sequencer_mixer::test_mixer_bgm_sequencer_and_se_ducking,
    ),
    (
        "AudioMixer BGM SPSC コマンド並行送信・停止反映",
        test_sequencer_mixer::test_mixer_bgm_spsc_commands_multithread,
    ),
    (
        "シーケンサ ストリームリサンプル送出・MML WAV 往復・一時削除",
        test_sequencer_mixer::test_sequencer_stream_resample_and_mml_wav,
    ),
    (
        "AudioMixer BGM シーケンサ複合出力 3 環境 0 ULP ダイジェスト一致",
        test_sequencer_mixer::test_mixer_bgm_sequencer_zero_ulp_digest,
    ),
    (
        "2層 AudioCaptureOptions・クォータ・不正入力バリデーション",
        test_capture::test_capture_options_and_validation,
    ),
    (
        "CaptureRingBuffer 1ch/2ch/4ch 統計・端数境界・50,000フレーム並行 SPSC",
        test_capture::test_capture_ring_single_and_multithread,
    ),
    (
        "録音安全弁1: フォーマット自動吸収・チャンク分割不変・3環境 0 ULP 一致",
        test_capture::test_capture_resampler_chunk_invariance_and_zero_ulp,
    ),
    (
        "録音安全弁2〜4: オーバーラン脱クリック・サニタイズ・不在退避・切断回収",
        test_capture_safety::test_capture_overrun_sanitize_fallback_and_states,
    ),
    (
        "録音ストリーム -> WAV ファイル書き出し E2E 連携・一時領域削除",
        test_capture_safety::test_capture_to_wav_e2e_tempdir,
    ),
    (
        "WASAPI 録音 ShareMode::Exclusive 拒否・未実装環境整合",
        test_wasapi_capture::test_wasapi_capture_exclusive_rejection,
    ),
    (
        "WASAPI ループバック録音 EventAsync・リサンプル・WAV・切断回収",
        test_wasapi_capture::test_wasapi_loopback_event_async_and_safety,
    ),
    (
        "WASAPI ループバック録音 Polling（上書き含む）・アイドル非ブロック終了",
        test_wasapi_capture::test_wasapi_loopback_polling_and_idle_shutdown,
    ),
    (
        "WASAPI マイク録音 EventAsync/Polling 実機または不在安全退避",
        test_wasapi_capture::test_wasapi_microphone_event_and_polling,
    ),
    (
        "Linux 録音 PCM 6形式デコーダ 0 ULP・Pulse 分割フレーミング・模擬ソケット往復",
        test_linux_capture::test_linux_capture_codecs_framing_and_mock,
    ),
    (
        "Linux 録音 LinuxBackendPolicy 全4種×CaptureMode 2種×DriveMode 2種 実機/退避",
        test_linux_capture::test_linux_capture_policy_matrix,
    ),
    (
        "Linux 録音 安全弁1（16kHz/1ch・48kHz/2ch）と一時停止/切断/終了安全性",
        test_linux_capture::test_linux_capture_resample_and_lifecycle,
    ),
    (
        "デバイス ID / DeviceSelector 検証・正規化・マッチング",
        test_devices::test_device_id_selector_validation_and_matching,
    ),
    (
        "VirtualDeviceBus 列挙・明示選択・リサンプル 0 ULP・ミキサー統合",
        test_devices::test_virtual_bus_enumeration_selection_and_resample,
    ),
    (
        "実 OS デバイス列挙・明示 ID オープン・Linux Pulse 模擬検証",
        test_devices::test_os_device_enumeration_and_mocks,
    ),
    (
        "自動再接続 Disabled 後方互換性（ReturnError / FallbackToNull）",
        test_reconnect::test_reconnect_disabled_backward_compat,
    ),
    (
        "自動再接続 ヘッドホン抜去フェイルオーバー・動的再構成",
        test_reconnect::test_headset_unplug_failover_and_dynamic_reconfigure,
    ),
    (
        "自動再接続 同一デバイス一時瞬断復帰・試行上限枯渇遷移",
        test_reconnect::test_same_device_transient_reconnect_and_exhaustion,
    ),
    (
        "自動再接続 録音ストリーム切替・Linux Pulse ソケット再接続模擬検証",
        test_reconnect::test_capture_reconnect_and_linux_socket_mock,
    ),
    (
        "WASAPI 排他 PCM 5 形式 0 ULP 決定論往復・サニタイズ",
        test_exclusive::test_pcm_five_formats_zero_ulp_roundtrip,
    ),
    (
        "WASAPI 排他交渉ステートマシン（0x88890019 再試行・退避）",
        test_exclusive::test_exclusive_negotiator_state_machine,
    ),
    (
        "WASAPI 排他モード実機プローブ（出力・共有退避・Loopback 拒否）",
        test_exclusive::test_windows_exclusive_live_probe,
    ),
    (
        "コーデック基盤: 全15コンテナマジック判別・未実装コンテナ安全拒否",
        test_codec_foundation::test_probe_all_magic_bytes_and_unsupported,
    ),
    (
        "コーデック基盤: 悪意ヘッダ・巨大サイズ偽装・チャンク洪水クォータ防御",
        test_codec_foundation::test_codec_quota_malicious_headers,
    ),
    (
        "WAV 非圧縮4形式 (U8/I16/I24/I32) 0-bit 完全往復",
        test_codec_wav_pcm::test_wav_lpcm_4formats_bit_exact_roundtrip,
    ),
    (
        "WAV IEEE Float 32/64-bit 0 ULP 完全往復・サニタイズ",
        test_codec_wav_pcm::test_wav_float32_float64_and_sanitize,
    ),
    (
        "WAV WAVEFORMATEXTENSIBLE 5.1ch 24-in-32 ＆ 奇数長 data 境界整合",
        test_codec_wav_pcm::test_wav_extensible_51ch_and_odd_padding,
    ),
    (
        "G.711 A-law/mu-law 全256コード恒等往復・WAV ストリーミング検証",
        test_codec_wav_comp::test_g711_all_codes_and_wav_roundtrip,
    ),
    (
        "IMA ADPCM / MS ADPCM マルチブロック往復・fact 端数トリム・3環境ダイジェスト",
        test_codec_wav_comp::test_adpcm_ima_and_ms_multiblock_roundtrip,
    ),
    (
        "全符号化形式 サンプルフレーム精度シーク（ADPCM ブロック途中含む）",
        test_codec_wav_comp::test_sample_accurate_seek_all_encodings,
    ),
    (
        "Wave64 / RF64 / BW64 双方向往復・8B境界パディング・64-bit fact",
        test_codec_rf64_w64::test_wave64_rf64_and_bw64_roundtrip,
    ),
    (
        "AutoRf64 4GiB 未満確定・仮想 5GB 超 RF64+ds64 自動昇格・固定 Wav 拒否",
        test_codec_rf64_w64::test_auto_rf64_below_and_above_4gib_virtual,
    ),
    (
        "Wave64 実ファイル往復・TempDirectory 削除・ChiptuneSynth->Stream 統合",
        test_codec_rf64_w64::test_file_roundtrip_and_stage2_synth_pipeline,
    ),
    (
        "AIFF IEEE 80-bit 黄金ベクタ・端数丸め・異常値拒否",
        test_codec_aiff::test_ieee80_golden_vectors_rounding_and_rejections,
    ),
    (
        "AIFF / AIFF-C 全符号化往復・ima4 互換・フレーム精度シーク",
        test_codec_aiff::test_aiff_and_aifc_all_encodings_roundtrip_and_seek,
    ),
    (
        "AIFF SSND 先行配置・パディング・ファイル往復・異常系防御",
        test_codec_aiff::test_aiff_chunk_ordering_padding_file_io_and_malicious,
    ),
    (
        "AIFF / AIFF-C 3 環境完全一致ダイジェスト検証",
        test_codec_aiff::test_aiff_three_env_deterministic_digests,
    ),
    (
        "AU / SND 全 8 符号化往復・アノテーション・ファイル・シーク検証",
        test_codec_au::test_au_all_eight_encodings_annotation_file_and_seek,
    ),
    (
        "AU / SND AU_UNKNOWN_SIZE・自動判別・仮想 4GiB・異常系防御",
        test_codec_au::test_au_unknown_size_probe_and_malicious_headers,
    ),
    (
        "AU / SND 3 環境完全一致ダイジェスト検証",
        test_codec_au::test_au_three_env_deterministic_digests,
    ),
    (
        "QOA テーブル・qoa_div 非オーバーフロー・LMS・スライスビットパック検証",
        test_codec_qoa::test_qoa_tables_div_lms_and_slice_bitpack,
    ),
    (
        "QOA マルチch・境界フレーム数・SNR品質・サニタイズ検証",
        test_codec_qoa::test_qoa_multichannel_boundary_frames_and_snr,
    ),
    (
        "QOA サンプルフレーム精度シーク（0 差完全一致）検証",
        test_codec_qoa::test_qoa_sample_accurate_seek,
    ),
    (
        "QOA ストリーミングモード・自動判別・ファイル往復・ストリーム供給検証",
        test_codec_qoa::test_qoa_streaming_mode_probe_and_file_bridge,
    ),
    (
        "QOA 破損データ・異常ヘッダ・CodecQuota 防御検証",
        test_codec_qoa::test_qoa_corrupt_data_and_quota_defense,
    ),
    (
        "QOA 3 環境完全一致ダイジェスト検証",
        test_codec_qoa::test_qoa_three_env_deterministic_digests,
    ),
    (
        "FLAC CRC-8/CRC-16/MD5/UTF-8番号 ＆ RFC 9639 バイナリベクタ検証",
        test_codec_flac::test_flac_crc_md5_utf8_and_rfc9639_vector,
    ),
    (
        "FLAC 全4サブフレーム予測（CONSTANT/VERBATIM/FIXED 0..4/LPC 1..32）完全可逆検証",
        test_codec_flac::test_flac_all_subframe_predictors_lossless,
    ),
    (
        "FLAC 全ビット深度（8..32-bit・33-bit Side）・Wasted Bits・Rice/Rice2・8ch検証",
        test_codec_flac::test_flac_bit_depths_stereo_33bit_rice_and_8ch,
    ),
    (
        "FLAC 複合メタデータ・SEEKTABLE有無シーク精度・自動判別・ファイル/Stream連携",
        test_codec_flac_ext::test_flac_metadata_seek_probe_and_stream_bridge,
    ),
    (
        "FLAC RFC 9639 禁止パターン・CRC-8/CRC-16/MD5改ざん検知・CodecQuota防御",
        test_codec_flac_ext::test_flac_forbidden_patterns_tamper_and_quota,
    ),
    (
        "FLAC 3 環境完全一致ダイジェスト検証",
        test_codec_flac_ext::test_flac_three_env_deterministic_digests,
    ),
    (
        "FLAC エンコーダ: 全予測・Wasted Bits・VERBATIM上限・圧縮率検証",
        test_codec_flac_enc::test_flac_enc_subframes_predictors_and_wasted_bits,
    ),
    (
        "FLAC エンコーダ: 4〜32bit・1〜8ch・分割書込・極短ストリーム検証",
        test_codec_flac_enc::test_flac_enc_bit_depths_multichannel_and_streaming,
    ),
    (
        "FLAC エンコーダ: ステレオ相関5モード・33-bit Side極限検証",
        test_codec_flac_enc::test_flac_enc_stereo_modes_and_33bit_side_extremes,
    ),
    (
        "FLAC エンコーダ: Level0〜8・LPC32・Rice2/Escape・非標準レート検証",
        test_codec_flac_enc::test_flac_enc_levels_lpc32_rice2_and_rates,
    ),
    (
        "FLAC エンコーダ: MD5・改ざん検知・SEEKTABLEシーク・VORBIS_COMMENT検証",
        test_codec_flac_enc_ext::test_flac_enc_metadata_md5_seektable_and_comments,
    ),
    (
        "FLAC エンコーダ: 自動判別・ファイル往復・ChiptuneSynth統合検証",
        test_codec_flac_enc_ext::test_flac_enc_probe_file_and_synth_integration,
    ),
    (
        "FLAC エンコーダ: 不正設定・クォータ・レンジ外・状態違反の非パニック拒否",
        test_codec_flac_enc_ext::test_flac_enc_invalid_options_quota_and_state_errors,
    ),
    (
        "FLAC エンコーダ: 3環境ビット完全一致ダイジェスト検証",
        test_codec_flac_enc_ext::test_flac_enc_three_env_deterministic_digests,
    ),
    (
        "Ogg CRC-32 検証とページ改ざん検出",
        test_codec_ogg::test_ogg_direct_crc32_and_page_tamper,
    ),
    (
        "Ogg 255 レーシング境界と Granule 規則",
        test_codec_ogg::test_ogg_lacing_boundaries_and_granule_rules,
    ),
    (
        "Ogg BOS コーデック識別とプローブ連携",
        test_codec_ogg::test_ogg_bos_codec_identification_and_probe,
    ),
    (
        "Ogg Granule 二分探索シークと Preroll",
        test_codec_ogg_seek::test_ogg_granule_binary_seek_and_preroll,
    ),
    (
        "Ogg 多重化ストリームと連鎖ストリーム",
        test_codec_ogg_seek::test_ogg_multiplexed_and_chained_streams,
    ),
    (
        "Ogg 破損再同期と Quota パケット爆弾防御",
        test_codec_ogg_seek::test_ogg_resync_corrupt_and_quota_defense,
    ),
    (
        "Ogg ファイル往復と 3 環境ダイジェスト",
        test_codec_ogg_seek::test_ogg_file_bridge_and_three_env_digests,
    ),
    (
        "Vorbis ビットリーダと数値プリミティブ検証",
        test_codec_vorbis_core::test_vorbis_bitreader_and_numeric_primitives,
    ),
    (
        "Vorbis コードブック ハフマン木と VQ 検証",
        test_codec_vorbis_core::test_vorbis_codebook_huffman_and_vq,
    ),
    (
        "Vorbis Floor 0/1 と Residue 0/1/2 検証",
        test_codec_vorbis_core::test_vorbis_floors_and_residues,
    ),
    (
        "Vorbis 高速 IMDCT と長短 TDAC 窓検証",
        test_codec_vorbis_math::test_vorbis_fast_imdct_and_tdac_windows,
    ),
    (
        "Vorbis Comment とゲーム用ループタグ検証",
        test_codec_vorbis_math::test_vorbis_comments_and_game_loop_tags,
    ),
    (
        "Vorbis E2E モノ/ステレオ結合・波形忠実度・連鎖検証",
        test_codec_vorbis_stream::test_vorbis_e2e_mono_stereo_coupling_and_fidelity,
    ),
    (
        "Vorbis 長短ハイブリッド遷移・Floor 0・Residue 0 検証",
        test_codec_vorbis_stream::test_vorbis_hybrid_blocks_floor0_and_residue01,
    ),
    (
        "Vorbis サンプル精度シーク・ループ位置ジャンプ検証",
        test_codec_vorbis_stream::test_vorbis_sample_accurate_seek_and_loop_jump,
    ),
    (
        "Vorbis 自動判別・ファイル/Stream連携・異常系防御",
        test_codec_vorbis_stream::test_vorbis_probe_file_stream_and_malicious_defense,
    ),
    (
        "Vorbis 3 環境 0 ULP 完全一致ダイジェスト検証",
        test_codec_vorbis_stream::test_vorbis_three_env_zero_ulp_digests,
    ),
    (
        "MP3 全 9 サンプルレート・モード・CRC-16 ヘッダ解析",
        test_codec_mp3_core::test_mp3_headers_all_rates_modes_and_crc,
    ),
    (
        "MP3 偽同期スキップ・2 フレームロック・異常系/クォータ防御",
        test_codec_mp3_core::test_mp3_sync_lock_false_sync_and_errors,
    ),
    (
        "MP3 ID3v2/v1/APEv2・iTunSMPB・Xing/Info/LAME/VBRI 解析",
        test_codec_mp3_core::test_mp3_tags_id3_ape_xing_lame_and_vbri,
    ),
    (
        "MP3 Table B.7 ハフマン木 Kraft 等式・往復復号検証",
        test_codec_mp3_dsp::test_mp3_huffman_tables_kraft_and_roundtrip,
    ),
    (
        "MP3 ビットリザーバ・MPEG-1/LSF スケールファクタ検証",
        test_codec_mp3_dsp::test_mp3_reservoir_and_scalefactors,
    ),
    (
        "MP3 逆量子化・MS/IS・Reorder・Alias・IMDCT・ポリフェーズ検証",
        test_codec_mp3_dsp::test_mp3_requant_stereo_reorder_alias_imdct_polyphase,
    ),
    (
        "MP3 E2E 合成ストリーム復号・ギャップレス・出力形式検証",
        test_codec_mp3_stream::test_mp3_e2e_gapless_formats_and_energy,
    ),
    (
        "MP3 サンプル精度シーク 0 ULP 完全一致検証",
        test_codec_mp3_stream::test_mp3_seek_zero_ulp_exact,
    ),
    (
        "MP3 自動判別・ファイル往復・Stream ブリッジ統合検証",
        test_codec_mp3_stream::test_mp3_probe_file_and_stream_bridge,
    ),
    (
        "MP3 3 環境 0 ULP 完全一致ダイジェスト検証",
        test_codec_mp3_stream::test_mp3_three_env_zero_ulp_digests,
    ),
    (
        "Opus TOC 全 32 構成・Code 0..3・パディング・自己区切り検証",
        test_codec_opus_core::test_opus_toc_all_configs_and_framing,
    ),
    (
        "Opus 異常パケット・120ms 上限・パディング超過拒否検証",
        test_codec_opus_core::test_opus_packet_invalid_and_boundaries,
    ),
    (
        "Opus RangeDecoder 双方向往復・tell_frac・境界検証",
        test_codec_opus_core::test_opus_range_coder_roundtrip_and_bounds,
    ),
    (
        "Opus SILK 全帯域/レート復号・RFC 8251 極端 NLSF 検証",
        test_codec_opus_dsp::test_opus_silk_modes_and_rates,
    ),
    (
        "Opus CELT 全帯域/レート復号検証",
        test_codec_opus_dsp::test_opus_celt_modes_and_rates,
    ),
    (
        "Opus Hybrid・モード/ステレオ遷移・DTX 連続復号検証",
        test_codec_opus_dsp::test_opus_hybrid_and_mode_transitions,
    ),
    (
        "Opus PLC 隠蔽・In-band FEC (LBRR) 復元検証",
        test_codec_opus_dsp::test_opus_plc_and_lbrr_fec,
    ),
    (
        "Ogg Opus Pre-skip・EOS トリム・Q7.8 ゲイン・OpusTags 検証",
        test_codec_opus_stream::test_opus_ogg_preskip_trim_gain_and_tags,
    ),
    (
        "Ogg Opus マルチストリーム Family 1 (5.1ch) / Family 255 検証",
        test_codec_opus_stream::test_opus_multistream_families,
    ),
    (
        "Ogg Opus 80ms プリロールシーク・自動判別・ファイル往復検証",
        test_codec_opus_stream::test_opus_seek_probe_and_file_bridge,
    ),
    (
        "Ogg Opus 異常ヘッダ・CodecQuota 防御検証",
        test_codec_opus_stream::test_opus_malicious_headers_and_quota,
    ),
    (
        "Opus 3 環境 0 ULP 完全一致ダイジェスト検証",
        test_codec_opus_stream::test_opus_three_env_zero_ulp_digests,
    ),
    (
        "Opus RangeEncoder 鏡像 VBR/CBR・tell/tell_frac 往復検証",
        test_codec_opus_enc_core::test_opus_range_encoder_mirror_vbr_cbr_and_tell,
    ),
    (
        "Opus SILK-only 全帯域/フレーム長・LBRR FEC 往復検証",
        test_codec_opus_enc_core::test_opus_silk_only_all_configs_and_lbrr_fec,
    ),
    (
        "Opus CELT-only 全帯域/フレーム長・トランジェント往復検証",
        test_codec_opus_enc_core::test_opus_celt_only_all_configs_snr_and_transient,
    ),
    (
        "Opus Hybrid SWB/FB モノ/ステレオ往復検証",
        test_codec_opus_enc_core::test_opus_hybrid_swb_fb_mono_stereo_roundtrip,
    ),
    (
        "Opus エンコーダ CBR/CVBR/VBR ビットレート制御検証",
        test_codec_opus_enc_stream::test_opus_bitrate_modes_cbr_cvbr_vbr,
    ),
    (
        "Ogg Opus ギャップレス往復・Multistream・ループタグ・ファサード検証",
        test_codec_opus_enc_stream::test_ogg_opus_gapless_multistream_tags_seek_and_facade,
    ),
    (
        "Opus エンコーダ 異常系・RFC 6716 不成立・CodecQuota 防御検証",
        test_codec_opus_enc_stream::test_opus_encoder_invalid_params_and_quota_defense,
    ),
    (
        "Opus エンコーダ 3 環境 0 ULP 完全一致ダイジェスト検証",
        test_codec_opus_enc_stream::test_opus_encoder_three_env_zero_ulp_digests,
    ),
    (
        "Vorbis エンコーダ BitWriter・完全木・ヘッダ・Ogg 境界検証",
        test_codec_vorbis_enc_core::test_vorbis_bitwriter_codebooks_and_headers,
    ),
    (
        "Vorbis エンコーダ 高速順方向 MDCT・4 形状窓 Unity Gain 検証",
        test_codec_vorbis_enc_core::test_vorbis_mdct_unity_gain_and_four_windows,
    ),
    (
        "Vorbis エンコーダ Floor 1 フィッティング・Square-Polar 結合検証",
        test_codec_vorbis_enc_core::test_vorbis_floor1_fitting_and_square_polar_coupling,
    ),
    (
        "Vorbis エンコーダ 音響忠実度・品質単調性・多ch/多レート検証",
        test_codec_vorbis_enc_core::test_vorbis_acoustic_fidelity_quality_and_multichannel,
    ),
    (
        "Vorbis エンコーダ ギャップレス総フレーム一致・分割投入検証",
        test_codec_vorbis_enc_stream::test_vorbis_gapless_exact_frame_counts_and_chunking,
    ),
    (
        "Vorbis エンコーダ 過渡短長ブロック自動切替・0 ULP シーク検証",
        test_codec_vorbis_enc_stream::test_vorbis_transient_block_switching_and_seeking,
    ),
    (
        "Vorbis エンコーダ コメント・ループタグ・ファサード・異常系防御検証",
        test_codec_vorbis_enc_stream::test_vorbis_comments_loop_tags_facade_file_and_defense,
    ),
    (
        "Vorbis エンコーダ 3 環境 0 ULP 完全一致ダイジェスト検証",
        test_codec_vorbis_enc_stream::test_vorbis_encoder_three_env_zero_ulp_digests,
    ),
];

fn run_case(name: &str, func: TestFn, passed: &mut usize, failed: &mut usize) {
    match func() {
        Ok(()) => {
            *passed = passed.saturating_add(1);
            Console::write_line(&format!("PASS: {name}"));
        }
        Err(reason) => {
            *failed = failed.saturating_add(1);
            Console::write_line(&format!("FAIL: {name}: {reason}"));
        }
    }
}

fn suite_main() -> i32 {
    let mut passed = 0usize;
    let mut failed = 0usize;

    for &(name, func) in TEST_CASES {
        run_case(name, func, &mut passed, &mut failed);
    }
    for &(name, func) in test_codec_alac_registry::ALAC_TEST_CASES {
        run_case(name, func, &mut passed, &mut failed);
    }
    for &(name, func) in test_codec_v0112_registry::V0112_TEST_CASES {
        run_case(name, func, &mut passed, &mut failed);
    }

    Console::write_line(&format!("テスト集計: {passed} 件 PASS / {failed} 件 FAIL"));
    if failed == 0 { 0 } else { 1 }
}

dotrs::entry!(suite_main);
