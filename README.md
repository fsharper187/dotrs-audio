# dotrs-audio (v0.0.1)

`dotrs` v1.3 を基盤とする、外部 crates.io 依存ゼロ・`#![no_std]` クロスプラットフォーム オーディオライブラリです。

## 主な特徴（v0.0.1）

- **Thick Safe Core / Thin PAL アーキテクチャ**
  - OS 依存コードおよび `#[cfg(windows)]` / `#[cfg(target_os = "linux")]` は `crates/dotrs-audio-pal` 1 クレートのみに隔離。
  - `crates/dotrs-audio-core`、`crates/dotrs-audio`、`tests/link-probe`、`tests/suite`、`tests/runner` の全クレートで `#![forbid(unsafe_code)]`・OS 条件分岐ゼロ・完全 Panic-Free・直接添字ゼロを徹底。
  - Stage 1（`dotrs-audio-pal` と `dotrs-audio-core`）は相互非依存で並列ビルド可能な DAG 構成。
- **アプリ側に OS 分岐を書かせない 2 層オプション設計**
  - `AudioOutputOptions`（共通設定）＋ `WindowsOutputOptions` / `LinuxOutputOptions`（OS 別設定）を全 OS で常時コンパイル可能。
- **標準内蔵のオーディオ安全弁 4 点**
  1. フォーマット自動吸収（チャンネルマッパ ＆ 64-bit Q32.32 固定小数点位相＋ `MathF::fma` ストリーミング補間リサンプラ）
  2. 枯渇時脱クリック減衰器（直前フレーム値からの滑らかな減衰・`+0.0` 着地・`underrun_frames()` / 水位照会）
  3. `NaN` / `±Inf` 無音化・`[-1.0, 1.0]` クランプ・`-0.0 -> +0.0` 正規化
  4. デバイス不在・切断時の非パニック安全遷移（`ReturnError` / `FallbackToNull`）
- **Safe Lock-Free SPSC `PcmRingBuffer`**
  - 2ch 専用 `Box<[AtomicU64]>` パック経路および 1ch/マルチチャンネル用 `Box<[AtomicU32]>` 経路によるロックフリー・送受信時ヒープ確保ゼロ・境界パニックゼロ設計。
- **最小非圧縮 PCM `.wav` 書き出しヘルパー**
  - 16-bit LPCM（`0x0001`）および 32-bit IEEE Float（`0x0003`、`fact` チャンク付き）をバイト列生成・ファイル書き出し（`AudioQuota` 上限検証・サニタイズ付き）。

## 使用例（Panic-Free / 添字ゼロ）

```rust
use dotrs_audio::{
    AudioError, AudioOutputOptions, AudioOutputStream, AudioQuota, DriveMode,
    LinuxBackendPolicy, LinuxOutputOptions, OutputTarget, ShareMode, WindowsBackend,
    WindowsOutputOptions, encode_wav_pcm16_from_f32,
};

pub fn render_demo() -> Result<alloc::vec::Vec<u8>, AudioError> {
    let options = AudioOutputOptions::new()
        .with_sample_rate(44_100)
        .with_channels(1)
        .with_target(OutputTarget::Memory)
        .with_simulated_device_format(48_000, 2)
        .with_drive_mode(DriveMode::EventAsync)
        .with_windows(
            WindowsOutputOptions::new()
                .with_backend(WindowsBackend::Wasapi)
                .with_share_mode(ShareMode::Shared),
        )
        .with_linux(
            LinuxOutputOptions::new()
                .with_backend(LinuxBackendPolicy::AlsaOnly)
                .with_drive_mode_override(DriveMode::Polling),
        );

    let mut stream = AudioOutputStream::create(&options)?;
    let input = [0.0f32, 0.25, 0.5, 0.25];
    let _written = stream.write_frames_f32(&input)?;
    let _rendered = stream.pump_device_frames(64)?;
    let quota = AudioQuota::new();
    encode_wav_pcm16_from_f32(stream.captured_device_samples(), 48_000, 2, &quota)
}
```

## 検証・監査コマンド

Windows MSVC・WSL `dotrs-debian`（glibc）・WSL `dotrs-alpine`（musl）の全 3 環境で、3 フェーズ秒数計測・禁止ライブラリ非リンク機械監査・ソースコード機械品質監査を一括実行します。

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
