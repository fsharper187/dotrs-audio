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
  `WAVE_FORMAT_PCM` (`0x0001`), `WAVE_FORMAT_ADPCM` (`0x0002`),
  `WAVE_FORMAT_IEEE_FLOAT` (`0x0003`), `WAVE_FORMAT_ALAW` (`0x0006`),
  `WAVE_FORMAT_MULAW` (`0x0007`), `WAVE_FORMAT_DVI_ADPCM` (`0x0011`), and
  `WAVE_FORMAT_EXTENSIBLE` (`0xFFFE`).
- **EBU Tech 3306 (RF64) & ITU-R BS.2088 (BW64)**: 64-bit RIFF container
  extension (`RF64` / `BW64` identifiers, `ds64` chunk layout with 64-bit
  `riffSize`, `dataSize`, `sampleCount`, and chunk size table, plus
  in-place `JUNK` to `ds64` upgrade for streams exceeding 4 GiB).
- **Sony Wave64 (`.w64`) Public Format Specification**: 16-byte GUID chunk
  identifiers (`riff`, `wave`, `fmt `, `fact`, `data`, `junk`), 64-bit chunk
  sizes inclusive of headers, 8-byte boundary alignment padding, and 64-bit
  `fact` sample counts.
- **IMA Digital Audio Technical Standard & Microsoft ADPCM Public
  Specification**: 4-bit block-based ADPCM framing, standard 89-entry IMA step
  size table and 16-entry index delta table, channel-interleaved 4-byte IMA
  blocks (low nibble first), and Microsoft ADPCM 7 standard predictor
  coefficient pairs, block header ordering (`bPredictor`, `iDelta`, `iSamp1`,
  `iSamp2`), adaptation table, and high-nibble-first framing.
- **ITU-T Recommendation G.711**: Logarithmic 8-bit PCM companding laws
  (A-law with even-bit inversion `0x55`, and mu-law with bias `0x84` and
  clipping limit `32635`).
- **Microsoft Windows Core Audio APIs / WASAPI Public COM Specification**:
  Standard CLSID/IID values and binary vtable layouts for `IMMDeviceEnumerator`
  (including `EnumAudioEndpoints`), `IMMDeviceCollection`, `IPropertyStore`
  (`PKEY_Device_FriendlyName` / `PropVariantClear` via `ole32.dll`),
  `IMMDevice`, `IAudioClient` (including `IsFormatSupported`,
  `GetDevicePeriod`, and `AUDCLNT_SHAREMODE_EXCLUSIVE` alignment retry
  protocol for `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED` / `0x88890019`),
  `IAudioRenderClient`, and `IAudioCaptureClient`, plus
  `AUDCLNT_STREAMFLAGS_LOOPBACK`, `AUDCLNT_STREAMFLAGS_EVENTCALLBACK`,
  `AUDCLNT_BUFFERFLAGS_SILENT`, and `WAVEFORMATEX` / `WAVEFORMATEXTENSIBLE`
  (18-byte base and 40-byte extensible layouts, `wValidBitsPerSample`,
  `KSDATAFORMAT_SUBTYPE_PCM`, `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`).
- **PulseAudio Native Protocol (v16) Public Wire Format & Linux `AF_UNIX` ABI**:
  Clean-room implementation of the 20-byte big-endian `pstream` frame header,
  `tagstruct` field tags, inline PCM sample encodings (`U8`, `S16LE`, `S24LE`,
  `S24_32LE`, `S32LE`, `FLOAT32LE`), device enumeration opcodes
  (`OpGetSinkInfoList` / opcode 22, `OpGetSourceInfoList` / opcode 24),
  playback opcodes (`OpAuth`, `OpSetClientName`, `OpGetServerInfo`,
  `OpCreatePlaybackStream`, `OpDeletePlaybackStream`, `OpCorkPlaybackStream`,
  `OpRequest`, `OpPlaybackStreamKilled`), and capture opcodes
  (`OpCreateRecordStream`, `OpDeleteRecordStream`, `OpCorkRecordStream`,
  `OpRecordStreamKilled`, and `.monitor` / default-monitor loopback source
  resolution via `OpGetServerInfo`) over Linux `AF_UNIX` sockets with
  `MSG_NOSIGNAL` and `SCM_CREDENTIALS`. No LGPL-licensed `libpulse` source code
  or `/usr/include/pulse/*` headers were read, referenced, or linked.
- **ALSA Public C ABI (`libasound.so.2` runtime `dlopen`) & Linux Kernel
  `/dev/snd/pcmC*D*{p,c}` UAPI (`Linux-syscall-note`)**:
  - Tier 1 (`ActiveBackend::AlsaLib`) dynamically loads `libasound.so.2` at
    runtime via `dlopen` / `dlsym` using opaque handle types (`SndPcm`,
    `SndPcmHwParams`) and publicly documented playback/capture/enumeration C ABI
    function signatures only (`SND_PCM_STREAM_PLAYBACK`,
    `SND_PCM_STREAM_CAPTURE`, `snd_pcm_writei`, `snd_pcm_readi`, `snd_pcm_wait`,
    `snd_device_name_hint`, `snd_device_name_get_hint`,
    `snd_device_name_free_hint`). No compile-time `-lasound` link, no variadic
    error callbacks, and no LGPL-2.1 `alsa-lib` source code or internal macros
    were referenced or copied.
  - Tier 2 (`ActiveBackend::AlsaIoctl`) communicates directly with Linux kernel
    ALSA PCM character devices (`/dev/snd/pcmC*D*p` and `/dev/snd/pcmC*D*c`)
    using standard kernel system-call boundary UAPI `ioctl` numbers and layouts
    (`Linux-syscall-note` exception: `PVERSION`, `HW_REFINE`, `HW_PARAMS`,
    `PREPARE`, `START`, `DROP`, `PAUSE`, `RESUME`, `WRITEI_FRAMES`,
    `READI_FRAMES`). Device enumeration falls back to `/proc/asound/pcm` with
    `/dev/snd` `access(F_OK)` checks, and loopback capture inspects
    `/sys/class/sound/card*/id` (and `/proc/asound/cards`) for `snd-aloop`
    (`Loopback`) to avoid opening physical microphones.
- **Public Chiptune / DSP Acoustic Specifications (`dotrs-audio-synth`)**:
  - Clean-room waveform synthesis using publicly documented acoustic formulas:
    12-TET MIDI pitch conversion (`440 * 2^((n - 69) / 12)`), NTSC 2A03 APU
    public hardware constants (1,789,773 Hz CPU clock, 16-step noise and DPCM
    period tables, 15-bit LFSR feedback tap positions for long/short modes,
    1-bit LSB-first delta modulation +/-2 stepping on a 7-bit counter, and the
    resistor-ladder nonlinear DAC mixer approximation curves for Pulse and
    Triangle/Noise/DPCM groups).
  - Second-order polynomial PolyBLEP antialiasing correction formula as
    published by Välimäki and Huovilainen (IEEE Signal Processing Magazine,
    2007).
  - Digital biquad filter coefficient formulas (`LowPass`, `HighPass`,
    `BandPass`, Direct Form II Transposed) from the publicly published Robert
    Bristow-Johnson (RBJ) Audio EQ Cookbook.
  - 7-stage 1/f pinking filter coefficient approximation formula published by
    Paul Kellet (public DSP reference).
  - No GPL, LGPL, AGPL, or MPL emulator or synthesizer source code was read,
    referenced, or copied.
