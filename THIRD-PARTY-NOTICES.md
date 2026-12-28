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
- **EA IFF-85 & Apple AIFF v1.3 / AIFF-C Public Format Specifications**:
  Big-endian `FORM` (`AIFF` / `AIFC`) container layout, 2-byte even chunk
  alignment padding, `FVER` (`AIFCVersion1` / `0xA2805140`), `COMM` (including
  Pascal string `compressionName`), `SSND` (`offset` / `blockSize`), 80-bit
  IEEE 754 / Apple SANE extended floating-point sample rate encoding
  (explicit integer bit, bias `16383`), uncompressed and IEEE float sample
  types (`NONE`, `twos`, `sowt`, `raw `, `fl32`/`FL32`, `fl64`/`FL64`), G.711
  types (`ulaw`/`ULAW`, `alaw`/`ALAW`), and Apple QuickTime `ima4` 34-byte /
  64-sample packet ADPCM framing (big-endian 16-bit header with 9-bit signed
  predictor and 7-bit step index, low-nibble-first data).
- **Sun Microsystems / NeXT Audio File Format (`.au` / `.snd`) Public
  Specification**: 24-byte big-endian header (`magic = 0x2E736E64`,
  `data_offset`, `data_size` including `0xFFFFFFFF` unknown-size marker,
  `encoding`, `sample_rate`, `channels`), NUL-padded annotation region, and
  standard encodings `1` (mu-law), `2` (signed 8-bit LPCM), `3` (16-bit BE
  LPCM), `4` (24-bit BE LPCM), `5` (32-bit BE LPCM), `6` (32-bit BE IEEE
  float), `7` (64-bit BE IEEE float), and `27` (A-law).
- **IETF RFC 3533** (*The Ogg Encapsulation Format Version 0*) & **IETF RFC 5334** (*Ogg Media Types*):
  Clean-room implementation of the Ogg page framing (`OggS` capture pattern,
  stream structure version `0`, `CONTINUED` / `BOS` / `EOS` header type flags,
  64-bit little-endian `granule_position` including `-1`, serial number, page
  sequence number, direct MSB-first CRC-32 with polynomial `0x04C11DB7`, init
  `0`, xorout `0`), 255-byte lacing segmentation, streaming packet
  reassembly/fragmentation, multiplexed/chained logical streams, and binary
  granule-position seeking.
- **Xiph.Org Foundation — Vorbis I Specification** (*Ogg Vorbis I format
  specification*, publicly published): Clean-room implementation of the LSB-first
  bitpacker, `ilog`, `float32_unpack`, `lookup1_values`, canonical Huffman
  codebook decoding (including empty and single-entry rules) and VQ lookup
  types 1/2, Identification / Comment / Setup header packets, Floor Type 0
  (Bark map and LSP cosine product) and Floor Type 1 (neighbor prediction,
  Bresenham `render_line`, and 256-entry `floor1_inverse_dB_table`), Residue
  Types 0/1/2 (including end-of-packet graceful stop), Mapping Type 0 with
  square-polar inverse channel coupling, fast IMDCT with Vorbis slope windows
  and long/short overlap-add transitions, EOS sample trimming, chained stream
  handling, and Vorbis Comment game loop tags (`LOOPSTART` / `LOOPLENGTH` /
  `LOOPEND`). Also includes the clean-room Ogg Vorbis I streaming encoder
  (`VorbisBitWriter`, pure-integer `float32_pack`, complete Kraft-exact Huffman
  codebooks with 2D lattice VQ lookup type 1 cascades, fast `O(N log N)` forward
  MDCT with 4-shape hybrid windows and transient switching, Bark-spaced Floor 1
  fitting and delta folding with decoder-identical curve resynthesis,
  square-polar stereo coupling, Residue Types 1/2 multi-pass encoding, header
  page isolation per Appendix A.2, sample-accurate EOS granule trimming, and
  game loop metadata serialization). No GPL, LGPL, AGPL, or MPL licensed code
  was read, referenced, or copied.
- **IETF RFC 7845 §3–5** (*Ogg Encapsulation for the Opus Audio Codec*):
  Clean-room implementation of `OpusHead` identification header parsing and
  serialization (version 1..=15 validation, channels, `pre_skip`,
  `input_sample_rate`, Q7.8 `output_gain`, Channel Mapping Families 0 / 1 Vorbis
  order / 255 discrete), `OpusTags` metadata parsing and serialization
  (`R128_TRACK_GAIN` / `R128_ALBUM_GAIN` and game loop tags `LOOPSTART` /
  `LOOPLENGTH` / `LOOPEND`), BOS/tags page isolation checks, 48 kHz granule
  rate pre-skip and EOS end-trimming (decoder and encoder), and 80 ms
  (3,840-sample) pre-roll convergence seeking.
- **IETF RFC 6716** (*Definition of the Opus Audio Codec*) & **IETF RFC 8251**
  (*Updates to the Opus Audio Codec*):
  Clean-room Pure Safe Rust implementation of TOC / Code 0..3 packet framing
  (including RFC 8251 §4 padding bounds checks and Appendix B self-delimiting
  multistream framing), dual-ended forward range + backward raw-bit entropy
  decoder and encoder (`RangeDecoder`, `OpusRangeEncoder`, `tell` /
  `tell_frac`, Laplace model), SILK linear prediction layer (NLSF 2-stage
  quantization / inverse quantization with RFC 8251 §7 overflow clamping,
  autocorrelation / Levinson-Durbin / `a2nlsf` / `silk_nlsf2a` with RFC 8251 §6
  chirping stability control, pitch/LTP and shell excitation coding, MS-to-LR
  adaptive stereo with RFC 8251 §3 state reset, deterministic resampler, PLC,
  and LBRR in-band FEC), CELT MDCT layer (21 eBands, coarse/fine/finalise
  energy with RFC 8251 §8 energy cap, dynamic allocation, greedy PVQ + CWRS
  algebraic coding, Haar/rotation/intensity/dual stereo, RFC 8251 §9 hybrid
  folding and LCG fallback, anti-collapse, forward TDAC MDCT and mixed-radix
  IMDCT with low-delay overlap-add, comb postfilter, pre-emphasis/de-emphasis,
  and pitch-correlated PLC), and Hybrid / 5 ms redundancy transition encoding
  and decoding. No GPL, LGPL, AGPL, or MPL licensed source code was read,
  referenced, or copied.
- **IETF RFC 9639 §10** (*FLAC-in-Ogg Mapping*):
  BOS identification header parsing (`\x7FFLAC`, major/minor version, header
  packet count, `fLaC`, and embedded 34-byte `STREAMINFO` attributes).
- **Apple Lossless Audio Codec (ALAC) Public Specification & Magic Cookie
  Format** (Apache License 2.0 public documentation):
  Clean-room Pure Safe Rust implementation of `ALACSpecificConfig` (24-byte
  big-endian), `ALACChannelLayoutInfo` (`chan`, 24-byte big-endian, standard
  channel layout tags for 1..=8ch), legacy QuickTime `frma` + `alac` FullBox
  wrapping, MSB-first bitstream framing (`ID_SCE`, `ID_CPE`, `ID_LFE`,
  `ID_DSE`, `ID_FIL`, `ID_END`), uncompressed escape frames, 20/24/32-bit
  shifted LSB separation and recombination, stereo decorrelation (`mix` /
  `unmix`), dynamic LMS adaptive FIR prediction (`prediction_type` 0 and 15,
  order 0..=31), and adaptive truncated binary Golomb-Rice coding
  (`M = 2^k - 1` with zero-run `zmode`). No GPL, LGPL, AGPL, or MPL licensed
  code was read, referenced, or copied.
- **Apple Core Audio Format Specification 1.0 (`.caf`)**:
  Clean-room implementation of `caff` container framing (version 1, no chunk
  padding), `desc` (`alac` and `lpcm` signed 8/16/24/32-bit BE/LE and IEEE
  float 32/64-bit BE/LE), `kuki`, `pakt` (MSB-continuation 7-bit big-endian
  variable-length integers), `chan`, `info`, and `data` (including `-1`
  EOF-terminated streaming size handling).
- **ISO/IEC 14496-12 (*ISO Base Media File Format*) / MPEG-4 Audio (`.m4a`)**:
  Clean-room implementation of 32-bit / 64-bit `largesize` / EOF-terminated
  box and FullBox parsing, `ftyp`, `moov` (fast-start leading and trailing
  placement), `mvhd`, `trak`, `tkhd`, `edts` / `elst` (v0/v1), `mdia`, `mdhd`
  (v0/v1), `hdlr` (`soun` track discovery and extraction), `minf`, `stbl`
  (`stsd` v0/v1/v2 `AudioSampleEntry`, `stts`, `stsc`, `stsz`, `stz2`, `stco`,
  `co64`), and streaming `mdat` writer with automatic 64-bit header and `co64`
  promotion. No GPL, LGPL, AGPL, or MPL licensed code was read, referenced, or
  copied.
- **ISO/IEC 11172-3 (MPEG-1 Audio Layer III), ISO/IEC 13818-3 (MPEG-2 LSF Layer
  III), & MPEG-2.5 Extended Sample Rate Specification**:
  Clean-room implementation of MP3 Layer III frame header parsing (all 9 sample
  rates, CRC-16, 2-frame sync lock), fixed-capacity bit reservoir, MPEG-1 and
  LSF side info / scalefactors (`scfsi`, 9-bit `scalefac_compress`, Intensity
  Stereo right-channel partition rules), Annex B Table B.7 Huffman decoding
  (Big-values with `linbits` and Count1 A/B), deterministic requantization,
  Short/Mixed reordering (including 8 kHz 72-line mixed boundary), MS and
  Intensity Stereo, Table B.9 alias reduction, 36/12-point IMDCT with Type
  0..3 windows and overlap-add, frequency inversion, and 32-band polyphase
  synthesis using Annex B Table B.3 window coefficients `D`. No GPL, LGPL,
  AGPL, or MPL licensed decoder/encoder code was read, referenced, or copied.
  - Note: The compact packed binary tree structure for Annex B Table B.7
    Huffman tables and 16-bit scaled Table B.3 synthesis window numerators are
    cross-verified against public-domain (CC0-1.0) standard table layouts.
- **ID3v1 / ID3v1+ / ID3v2.2 / ID3v2.3 / ID3v2.4 (`iTunSMPB`), APEv1/v2,
  Lyrics3v2, Xing / Info / LAME Info Tag, & Fraunhofer VBRI Public
  Specifications**:
  Clean-room header skipping, Synchsafe integer decoding, footer handling,
  streaming `COMM` / `COM` `iTunSMPB` extraction, trailing tag boundary
  exclusion, and VBR / gapless delay-padding metadata parsing (with standard
  Layer III synthesis delay compensation of 529 frames).
- **IETF RFC 9639** (*Free Lossless Audio Codec (FLAC)*, December 2024):
  Clean-room implementation of the FLAC stream marker (`fLaC`), metadata blocks
  (`STREAMINFO`, `SEEKTABLE`, `VORBIS_COMMENT`, `PADDING`), frame headers, CRC-8
  (`0x07`) and CRC-16 (`0x8005`) checksums, UTF-8-like coded frame/sample
  numbers with overlong rejection, adaptive stereo decorrelation (`LeftSide`,
  `SideRight`, `MidSide`), `CONSTANT` / `VERBATIM` / `FIXED` / `LPC`
  subframe decoding and encoding (using classical Welch parabolic windowing and
  Levinson-Durbin recursion with pure IEEE 754 arithmetic), wasted bits, and
  Partitioned Rice / Rice2 residual coding (including escape partitions). No
  GPL, LGPL, AGPL, MPL, or external FLAC library source code was copied.
- **IETF RFC 1321** (*The MD5 Message-Digest Algorithm*): Clean-room pure
  integer implementation of MD5 used solely for RFC 9639 §8.2 decoded/encoded
  audio integrity verification (`STREAMINFO.md5_signature`).
- **Quite OK Audio Format (QOA) Specification Version 1.1** (`qoaformat.org`,
  Dominic Szablewski): 8-byte file header (`qoaf`, 32-bit BE sample count with
  `0` for streaming mode), self-contained frame header (8 bytes BE, 1..=31
  channels, 24-bit sample rate, 1..=5120 frames, exact frame byte length),
  4-tap Sign-Sign LMS predictor state (16 bytes BE per channel), 64-bit
  channel-interleaved slices (4-bit `sf_quant` + 20 x 3-bit residuals), fixed
  integer quantization/dequantization tables, and Q.16 reciprocal rounding
  division. Clean-room implementation based on the public specification and MIT
  License reference design below.
  - Reference Notice: `Copyright (c) 2023, Dominic Szablewski - https://phoboslab.org`
  - License: MIT License (Permission is hereby granted, free of charge, to any
    person obtaining a copy of this software and associated documentation files
    (the "Software"), to deal in the Software without restriction, including
    without limitation the rights to use, copy, modify, merge, publish,
    distribute, sublicense, and/or sell copies of the Software, and to permit
    persons to whom the Software is furnished to do so, subject to the
    following conditions: The above copyright notice and this permission notice
    shall be included in all copies or substantial portions of the Software.
    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.)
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
- **WavPack 4/5 Public Block & Sub-block Format Specification** (David Bryant,
  BSD-3-Clause published format documentation):
  Clean-room Pure Safe Rust implementation of the 32-byte little-endian `wvpk`
  block header (40-bit `block_index` / `total_samples`, flags, standard 15-entry
  sample rate table, and 32-bit CRC), metadata sub-block framing (`ODD_SIZE`,
  `LARGE`, `ID_DECORR_*`, `ID_ENTROPY_VARS`, `ID_HYBRID_PROFILE`,
  `ID_FLOAT_INFO`, `ID_INT32_INFO`, `ID_WV_BITSTREAM`, `ID_WVC_BITSTREAM`,
  `ID_WVX_BITSTREAM`, `ID_CHANNEL_INFO`, `ID_SAMPLE_RATE`), pure-integer
  `log2`/`exp2`/weight lookup math, adaptive LMS decorrelation passes with Joint
  Stereo M/S and `FALSE_STEREO`, 3-median adaptive Golomb-Rice entropy coding,
  closed-loop hybrid lossy encoding with lossless `.wvc` correction stream
  restoration, and extended 32-bit integer / IEEE `f32` lossless coding. No GPL,
  LGPL, AGPL, or MPL decoder/encoder source code was read, referenced, or
  copied.
- **Standard MIDI File (SMF) 1.0 Specification & General MIDI System Level 1
  (GM1) Public Standard** (MIDI Manufacturers Association / AMEI):
  Clean-room Pure Safe Rust implementation of `MThd` / `MTrk` chunks (Format 0
  and Format 1), 28-bit variable-length quantities (VLQ), strict SMF 1.0 Running
  Status reset semantics across Meta and SysEx events, SMPTE and PPQN time
  divisions with 128-bit integer tempo mapping, GM System On reset detection,
  game BGM loop markers (`CC 111`, `loopStart` / `loopEnd`), and built-in
  SoundFont-free synthesis mapping GM1 128 programs and Channel 10 percussion
  onto `dotrs-audio-synth` oscillators, envelopes, LFOs, filters, and 2A03
  chiptune voices. No external SoundFont (`.sf2`) files and no GPL, LGPL,
  AGPL, or MPL MIDI synthesizer source code (such as FluidSynth, TiMidity++, or
  WildMIDI) were read, referenced, or included.
