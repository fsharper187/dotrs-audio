# THIRD-PARTY-NOTICES

## Clean-Room Implementation Statement / クリーンルーム実装声明

`dotrs-audio` is an independent, clean-room, Pure Safe Rust (`#![no_std]` with
`alloc`, zero external crates.io dependencies) audio library built on top of the
local `dotrs` standard library.

- No external crates.io packages are used anywhere in the workspace.
- No GPL, LGPL, AGPL, or MPL licensed code has been referenced, copied, or
  included.

`dotrs-audio` は、ローカルの `dotrs` 標準ライブラリを基盤とし、外部 crates.io
依存ゼロ・`#![no_std]` + `alloc` で新規に書き起こしたクリーンルーム実装です。
GPL / LGPL / AGPL / MPL 等のコピーレフト・制限付きライセンスに属するコードの
参照および混入は一切ありません。

## Public Specifications Referenced / 参照した公開標準仕様

- **RIFF WAVE Multimedia Programming Interface and Data Specifications 1.0**
  (IBM / Microsoft): Chunk layout (`RIFF`, `WAVE`, `fmt `, `fact`, `data`) and
  little-endian uncompressed PCM encoding.
- **IETF RFC 2361** (*WAVE and AVI Codec Registries*): Format tags
  `WAVE_FORMAT_PCM` (`0x0001`) and `WAVE_FORMAT_IEEE_FLOAT` (`0x0003`).
- **Microsoft Windows Core Audio APIs / WASAPI Public COM Specification**:
  Standard CLSID/IID values and binary vtable layouts for `IMMDeviceEnumerator`,
  `IMMDevice`, `IAudioClient`, and `IAudioRenderClient`, plus
  `WAVEFORMATEX` / `WAVEFORMATEXTENSIBLE` (18-byte base and 40-byte extensible
  layouts, `KSDATAFORMAT_SUBTYPE_PCM`, `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`).
- **PulseAudio Native Protocol (v16) Public Wire Format & Linux `AF_UNIX` ABI**:
  Clean-room implementation of the 20-byte big-endian `pstream` frame header,
  `tagstruct` field tags, inline PCM sample encodings (`S16LE`, `S24LE`, `S32LE`,
  `FLOAT32LE`), and control opcodes (`OpAuth`, `OpSetClientName`,
  `OpGetServerInfo`, `OpCreatePlaybackStream`, `OpDeletePlaybackStream`,
  `OpCorkPlaybackStream`, `OpRequest`, `OpPlaybackStreamKilled`) over Linux
  `AF_UNIX` sockets with `MSG_NOSIGNAL` and `SCM_CREDENTIALS`. No LGPL-licensed
  `libpulse` source code or `/usr/include/pulse/*` headers were read,
  referenced, or linked.
- **ALSA Public C ABI (`libasound.so.2` runtime `dlopen`) & Linux Kernel
  `/dev/snd/pcmC*D*p` UAPI (`Linux-syscall-note`)**:
  - Tier 1 (`ActiveBackend::AlsaLib`) dynamically loads `libasound.so.2` at
    runtime via `dlopen` / `dlsym` using opaque handle types (`SndPcm`,
    `SndPcmHwParams`) and publicly documented C ABI function signatures only.
    No compile-time `-lasound` link, no variadic error callbacks, and no
    LGPL-2.1 `alsa-lib` source code or internal macros were referenced or
    copied.
  - Tier 2 (`ActiveBackend::AlsaIoctl`) communicates directly with Linux kernel
    ALSA PCM character devices (`/dev/snd/pcmC*D*p`) using standard kernel
    system-call boundary UAPI `ioctl` numbers and layouts (`Linux-syscall-note`
    exception: `PVERSION`, `HW_REFINE`, `HW_PARAMS`, `PREPARE`, `START`, `DROP`,
    `PAUSE`, `RESUME`, `WRITEI_FRAMES`).
