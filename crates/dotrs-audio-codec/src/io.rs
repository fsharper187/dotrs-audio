use alloc::boxed::Box;
use alloc::vec::Vec;
#[cfg(feature = "fs")]
use dotrs::System::IO::{AsPath, File, Path, Read, Seek, SeekFrom, Write};

use crate::error::{CodecError, CodecErrorKind, CodecResult};

const INITIAL_VEC_CAP_LIMIT: usize = 65_536;

/// コーデック共通の同期読み取りトレイトです。
pub trait CodecRead {
    /// 最大 `out.len()` バイトを読み取り、実際に読み取ったバイト数を返します（EOF は `0`）。
    fn read_up_to(&mut self, out: &mut [u8]) -> CodecResult<usize>;

    /// `out.len()` バイトを厳密に読み取ります。途中で EOF の場合は `UnexpectedEof` を返します。
    fn read_exact_bytes(&mut self, mut out: &mut [u8]) -> CodecResult<()> {
        while !out.is_empty() {
            let n = self.read_up_to(out)?;
            if n == 0 {
                return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
            }
            let Some(rest) = out.get_mut(n..) else {
                return Err(CodecError::new(
                    CodecErrorKind::IoError,
                    "読み取りバイト数がバッファ長を超過しました",
                ));
            };
            out = rest;
        }
        Ok(())
    }
}

/// コーデック共通のランダムアクセスシークトレイトです。
pub trait CodecSeek {
    /// 現在のバイト位置を返します。
    fn position(&mut self) -> CodecResult<u64>;

    /// 先頭からの絶対バイト位置へ移動し、移動後の位置を返します。
    fn seek_abs(&mut self, pos: u64) -> CodecResult<u64>;

    /// ストリーム総バイト長が判明している場合に返します。
    fn stream_len(&mut self) -> CodecResult<Option<u64>>;
}

/// 読み取りとシークを両方備えるストリームトレイトです。
pub trait CodecReadSeek: CodecRead + CodecSeek {}

impl<T: CodecRead + CodecSeek + ?Sized> CodecReadSeek for T {}

/// コーデック共通の同期書き込みトレイトです。
pub trait CodecWrite {
    /// `data` の全バイトを書き込みます。
    fn write_all_bytes(&mut self, data: &[u8]) -> CodecResult<()>;

    /// `count` バイト分のゼロを書き込みます（仮想シンク等で O(1) 最適化可能）。
    fn write_zero_bytes(&mut self, count: u64) -> CodecResult<()> {
        write_zeros(self, count)
    }

    /// 内部バッファをフラッシュします。
    fn flush_bytes(&mut self) -> CodecResult<()>;
}

/// 書き込みとシークを両方備えるストリームトレイトです。
pub trait CodecWriteSeek: CodecWrite + CodecSeek {}

impl<T: CodecWrite + CodecSeek + ?Sized> CodecWriteSeek for T {}

impl<T: CodecRead + ?Sized> CodecRead for &mut T {
    fn read_up_to(&mut self, out: &mut [u8]) -> CodecResult<usize> {
        (**self).read_up_to(out)
    }
}

impl<T: CodecRead + ?Sized> CodecRead for Box<T> {
    fn read_up_to(&mut self, out: &mut [u8]) -> CodecResult<usize> {
        (**self).read_up_to(out)
    }
}

impl<T: CodecSeek + ?Sized> CodecSeek for &mut T {
    fn position(&mut self) -> CodecResult<u64> {
        (**self).position()
    }

    fn seek_abs(&mut self, pos: u64) -> CodecResult<u64> {
        (**self).seek_abs(pos)
    }

    fn stream_len(&mut self) -> CodecResult<Option<u64>> {
        (**self).stream_len()
    }
}

impl<T: CodecSeek + ?Sized> CodecSeek for Box<T> {
    fn position(&mut self) -> CodecResult<u64> {
        (**self).position()
    }

    fn seek_abs(&mut self, pos: u64) -> CodecResult<u64> {
        (**self).seek_abs(pos)
    }

    fn stream_len(&mut self) -> CodecResult<Option<u64>> {
        (**self).stream_len()
    }
}

impl<T: CodecWrite + ?Sized> CodecWrite for &mut T {
    fn write_all_bytes(&mut self, data: &[u8]) -> CodecResult<()> {
        (**self).write_all_bytes(data)
    }

    fn write_zero_bytes(&mut self, count: u64) -> CodecResult<()> {
        (**self).write_zero_bytes(count)
    }

    fn flush_bytes(&mut self) -> CodecResult<()> {
        (**self).flush_bytes()
    }
}

impl<T: CodecWrite + ?Sized> CodecWrite for Box<T> {
    fn write_all_bytes(&mut self, data: &[u8]) -> CodecResult<()> {
        (**self).write_all_bytes(data)
    }

    fn write_zero_bytes(&mut self, count: u64) -> CodecResult<()> {
        (**self).write_zero_bytes(count)
    }

    fn flush_bytes(&mut self) -> CodecResult<()> {
        (**self).flush_bytes()
    }
}

/// リーダーから 1 バイトを読み取ります。
pub fn read_u8(reader: &mut dyn CodecRead) -> CodecResult<u8> {
    let mut b = [0u8; 1];
    reader.read_exact_bytes(&mut b)?;
    Ok(b.first().copied().unwrap_or(0))
}

/// リーダーから 16-bit LE 整数を読み取ります。
pub fn read_u16_le(reader: &mut dyn CodecRead) -> CodecResult<u16> {
    let mut b = [0u8; 2];
    reader.read_exact_bytes(&mut b)?;
    Ok(u16::from_le_bytes(b))
}

/// リーダーから 16-bit 符号付き LE 整数を読み取ります。
pub fn read_i16_le(reader: &mut dyn CodecRead) -> CodecResult<i16> {
    let mut b = [0u8; 2];
    reader.read_exact_bytes(&mut b)?;
    Ok(i16::from_le_bytes(b))
}

/// リーダーから 32-bit LE 整数を読み取ります。
pub fn read_u32_le(reader: &mut dyn CodecRead) -> CodecResult<u32> {
    let mut b = [0u8; 4];
    reader.read_exact_bytes(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

/// リーダーから 64-bit LE 整数を読み取ります。
pub fn read_u64_le(reader: &mut dyn CodecRead) -> CodecResult<u64> {
    let mut b = [0u8; 8];
    reader.read_exact_bytes(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

/// リーダーから 16-bit BE 整数を読み取ります。
pub fn read_u16_be(reader: &mut dyn CodecRead) -> CodecResult<u16> {
    let mut b = [0u8; 2];
    reader.read_exact_bytes(&mut b)?;
    Ok(u16::from_be_bytes(b))
}

/// リーダーから 16-bit 符号付き BE 整数を読み取ります。
pub fn read_i16_be(reader: &mut dyn CodecRead) -> CodecResult<i16> {
    let mut b = [0u8; 2];
    reader.read_exact_bytes(&mut b)?;
    Ok(i16::from_be_bytes(b))
}

/// リーダーから 24-bit 符号なし BE 整数を読み取ります。
pub fn read_u24_be(reader: &mut dyn CodecRead) -> CodecResult<u32> {
    let mut b = [0u8; 3];
    reader.read_exact_bytes(&mut b)?;
    let [b0, b1, b2] = b;
    Ok(u32::from_be_bytes([0, b0, b1, b2]))
}

/// リーダーから 32-bit BE 整数を読み取ります。
pub fn read_u32_be(reader: &mut dyn CodecRead) -> CodecResult<u32> {
    let mut b = [0u8; 4];
    reader.read_exact_bytes(&mut b)?;
    Ok(u32::from_be_bytes(b))
}

/// リーダーから 32-bit 符号付き BE 整数を読み取ります。
pub fn read_i32_be(reader: &mut dyn CodecRead) -> CodecResult<i32> {
    let mut b = [0u8; 4];
    reader.read_exact_bytes(&mut b)?;
    Ok(i32::from_be_bytes(b))
}

/// リーダーから 64-bit BE 整数を読み取ります。
pub fn read_u64_be(reader: &mut dyn CodecRead) -> CodecResult<u64> {
    let mut b = [0u8; 8];
    reader.read_exact_bytes(&mut b)?;
    Ok(u64::from_be_bytes(b))
}

/// リーダーから 64-bit 符号付き BE 整数を読み取ります。
pub fn read_i64_be(reader: &mut dyn CodecRead) -> CodecResult<i64> {
    let mut b = [0u8; 8];
    reader.read_exact_bytes(&mut b)?;
    Ok(i64::from_be_bytes(b))
}

/// リーダーから 32-bit IEEE 754 BE 浮動小数点数を読み取ります。
pub fn read_f32_be(reader: &mut dyn CodecRead) -> CodecResult<f32> {
    let mut b = [0u8; 4];
    reader.read_exact_bytes(&mut b)?;
    Ok(f32::from_be_bytes(b))
}

/// リーダーから 64-bit IEEE 754 BE 浮動小数点数を読み取ります。
pub fn read_f64_be(reader: &mut dyn CodecRead) -> CodecResult<f64> {
    let mut b = [0u8; 8];
    reader.read_exact_bytes(&mut b)?;
    Ok(f64::from_be_bytes(b))
}

/// ライターへ 16-bit BE 整数を書き込みます。
pub fn write_u16_be(writer: &mut dyn CodecWrite, val: u16) -> CodecResult<()> {
    writer.write_all_bytes(&val.to_be_bytes())
}

/// ライターへ 16-bit 符号付き BE 整数を書き込みます。
pub fn write_i16_be(writer: &mut dyn CodecWrite, val: i16) -> CodecResult<()> {
    writer.write_all_bytes(&val.to_be_bytes())
}

/// ライターへ 24-bit 符号なし BE 整数を書き込みます（`0x00FF_FFFF` 超過時は `InvalidParameter`）。
pub fn write_u24_be(writer: &mut dyn CodecWrite, val: u32) -> CodecResult<()> {
    if val > 0x00FF_FFFF {
        return Err(CodecError::new(
            CodecErrorKind::InvalidParameter,
            "24-bit 符号なし整数の上限を超過しました",
        ));
    }
    let [_, b1, b2, b3] = val.to_be_bytes();
    writer.write_all_bytes(&[b1, b2, b3])
}

/// ライターへ 32-bit BE 整数を書き込みます。
pub fn write_u32_be(writer: &mut dyn CodecWrite, val: u32) -> CodecResult<()> {
    writer.write_all_bytes(&val.to_be_bytes())
}

/// ライターへ 32-bit 符号付き BE 整数を書き込みます。
pub fn write_i32_be(writer: &mut dyn CodecWrite, val: i32) -> CodecResult<()> {
    writer.write_all_bytes(&val.to_be_bytes())
}

/// ライターへ 64-bit BE 整数を書き込みます。
pub fn write_u64_be(writer: &mut dyn CodecWrite, val: u64) -> CodecResult<()> {
    writer.write_all_bytes(&val.to_be_bytes())
}

/// ライターへ 64-bit 符号付き BE 整数を書き込みます。
pub fn write_i64_be(writer: &mut dyn CodecWrite, val: i64) -> CodecResult<()> {
    writer.write_all_bytes(&val.to_be_bytes())
}

/// ライターへ 64-bit IEEE 754 BE 浮動小数点数を書き込みます。
pub fn write_f64_be(writer: &mut dyn CodecWrite, val: f64) -> CodecResult<()> {
    writer.write_all_bytes(&val.to_be_bytes())
}

/// リーダーから固定長 4 バイトを読み取ります。
pub fn read_fourcc(reader: &mut dyn CodecRead) -> CodecResult<[u8; 4]> {
    let mut b = [0u8; 4];
    reader.read_exact_bytes(&mut b)?;
    Ok(b)
}

/// リーダーから固定長 16 バイトを読み取ります。
pub fn read_guid16(reader: &mut dyn CodecRead) -> CodecResult<[u8; 16]> {
    let mut b = [0u8; 16];
    reader.read_exact_bytes(&mut b)?;
    Ok(b)
}

/// シーク可能リーダーで指定バイト数を安全にスキップします。
pub fn skip_bytes(reader: &mut dyn CodecReadSeek, count: u64) -> CodecResult<()> {
    if count == 0 {
        return Ok(());
    }
    let cur = reader.position()?;
    let target = cur
        .checked_add(count)
        .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
    if let Some(len) = reader.stream_len()?
        && target > len
    {
        return Err(CodecError::from_kind(CodecErrorKind::UnexpectedEof));
    }
    let _ = reader.seek_abs(target)?;
    Ok(())
}

/// ゼロバイト列をチャンク単位で書き込みます。
pub fn write_zeros<W: CodecWrite + ?Sized>(writer: &mut W, mut count: u64) -> CodecResult<()> {
    const ZEROS: [u8; 64] = [0u8; 64];
    while count > 0 {
        let take = count.min(ZEROS.len() as u64) as usize;
        if let Some(slice) = ZEROS.get(..take) {
            writer.write_all_bytes(slice)?;
        }
        count = count.saturating_sub(take as u64);
    }
    Ok(())
}

/// バイトスライスに対するゼロコピー `CodecRead + CodecSeek` 実装です。
pub struct SliceReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> SliceReader<'a> {
    /// 参照スライスからリーダーを構築します。
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// 残りの未読バイト数を返します。
    pub const fn remaining_len(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    /// 内部スライス全体への参照を返します。
    pub const fn as_slice(&self) -> &'a [u8] {
        self.data
    }
}

impl CodecRead for SliceReader<'_> {
    fn read_up_to(&mut self, out: &mut [u8]) -> CodecResult<usize> {
        if out.is_empty() || self.pos >= self.data.len() {
            return Ok(0);
        }
        let avail = self.data.len().saturating_sub(self.pos);
        let n = avail.min(out.len());
        let end = self.pos.saturating_add(n);
        if let (Some(src), Some(dst)) = (self.data.get(self.pos..end), out.get_mut(..n)) {
            dst.copy_from_slice(src);
            self.pos = end;
            Ok(n)
        } else {
            Ok(0)
        }
    }
}

impl CodecSeek for SliceReader<'_> {
    fn position(&mut self) -> CodecResult<u64> {
        Ok(self.pos as u64)
    }

    fn seek_abs(&mut self, pos: u64) -> CodecResult<u64> {
        let len = self.data.len() as u64;
        if pos > len {
            return Err(CodecError::from_kind(CodecErrorKind::SeekOutOfRange));
        }
        let next = usize::try_from(pos)
            .map_err(|_| CodecError::from_kind(CodecErrorKind::SeekOutOfRange))?;
        self.pos = next;
        Ok(pos)
    }

    fn stream_len(&mut self) -> CodecResult<Option<u64>> {
        Ok(Some(self.data.len() as u64))
    }
}

/// 容量上限付きのインメモリ `CodecWrite + CodecSeek` 実装です。
pub struct VecWriter {
    buf: Vec<u8>,
    pos: usize,
    max_bytes: usize,
}

impl VecWriter {
    /// 指定した最大容量上限で空のライターを構築します。
    pub fn new(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            pos: 0,
            max_bytes,
        }
    }

    /// 初期容量ヒント付きで構築します（内部予約量は上限 64 KiB 以下に抑制）。
    pub fn with_capacity_capped(capacity_hint: usize, max_bytes: usize) -> Self {
        let cap = capacity_hint.min(max_bytes).min(INITIAL_VEC_CAP_LIMIT);
        Self {
            buf: Vec::with_capacity(cap),
            pos: 0,
            max_bytes,
        }
    }

    /// 現在の出力バッファ長を返します。
    pub const fn len(&self) -> usize {
        self.buf.len()
    }

    /// 出力バッファが空かどうかを返します。
    pub const fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// 出力バッファへの参照を返します。
    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    /// ライターを消費して出力バイト列を取り出します。
    pub fn into_vec(self) -> Vec<u8> {
        self.buf
    }
}

impl CodecWrite for VecWriter {
    fn write_all_bytes(&mut self, data: &[u8]) -> CodecResult<()> {
        if data.is_empty() {
            return Ok(());
        }
        let end = self
            .pos
            .checked_add(data.len())
            .ok_or_else(|| CodecError::from_kind(CodecErrorKind::ArithmeticOverflow))?;
        if end > self.max_bytes {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "インメモリ出力サイズがクォータ上限を超過しました",
            ));
        }

        if self.pos > self.buf.len() {
            self.buf.resize(self.pos, 0);
        }

        let overwrite_len = self.buf.len().saturating_sub(self.pos).min(data.len());
        if overwrite_len > 0 {
            let overwrite_end = self.pos.saturating_add(overwrite_len);
            if let (Some(dst), Some(src)) = (
                self.buf.get_mut(self.pos..overwrite_end),
                data.get(..overwrite_len),
            ) {
                dst.copy_from_slice(src);
            }
        }
        if overwrite_len < data.len()
            && let Some(tail) = data.get(overwrite_len..)
        {
            self.buf.extend_from_slice(tail);
        }
        self.pos = end;
        Ok(())
    }

    fn flush_bytes(&mut self) -> CodecResult<()> {
        Ok(())
    }
}

impl CodecSeek for VecWriter {
    fn position(&mut self) -> CodecResult<u64> {
        Ok(self.pos as u64)
    }

    fn seek_abs(&mut self, pos: u64) -> CodecResult<u64> {
        let next = usize::try_from(pos)
            .map_err(|_| CodecError::from_kind(CodecErrorKind::SeekOutOfRange))?;
        if next > self.max_bytes {
            return Err(CodecError::new(
                CodecErrorKind::QuotaExceeded,
                "インメモリシーク位置がクォータ上限を超過しました",
            ));
        }
        if next > self.buf.len() {
            self.buf.resize(next, 0);
        }
        self.pos = next;
        Ok(pos)
    }

    fn stream_len(&mut self) -> CodecResult<Option<u64>> {
        Ok(Some(self.buf.len() as u64))
    }
}

/// `dotrs::System::IO::File` をラップする読み取り・シークアダプタです。
#[cfg(feature = "fs")]
pub struct FileReader {
    file: File,
}

#[cfg(feature = "fs")]
fn open_file_reader_path(path: Path<'_>) -> CodecResult<FileReader> {
    let file = File::open(path).map_err(|_| {
        CodecError::new(
            CodecErrorKind::IoError,
            "オーディオ入力ファイルのオープンに失敗しました",
        )
    })?;
    Ok(FileReader { file })
}

#[cfg(feature = "fs")]
impl FileReader {
    /// 指定パスのファイルを読み取り専用で開きます。
    pub fn open(path: impl AsPath) -> CodecResult<Self> {
        open_file_reader_path(path.as_path())
    }

    /// 既存の `File` ハンドルから構築します。
    pub const fn from_file(file: File) -> Self {
        Self { file }
    }
}

#[cfg(feature = "fs")]
impl CodecRead for FileReader {
    fn read_up_to(&mut self, out: &mut [u8]) -> CodecResult<usize> {
        self.file.read(out).map_err(|_| {
            CodecError::new(
                CodecErrorKind::IoError,
                "オーディオ入力ファイルの読み取りに失敗しました",
            )
        })
    }
}

#[cfg(feature = "fs")]
impl CodecSeek for FileReader {
    fn position(&mut self) -> CodecResult<u64> {
        self.file.stream_position().map_err(|_| {
            CodecError::new(
                CodecErrorKind::IoError,
                "オーディオ入力ファイルの現在位置取得に失敗しました",
            )
        })
    }

    fn seek_abs(&mut self, pos: u64) -> CodecResult<u64> {
        self.file.seek(SeekFrom::Start(pos)).map_err(|_| {
            CodecError::new(
                CodecErrorKind::IoError,
                "オーディオ入力ファイルのシークに失敗しました",
            )
        })
    }

    fn stream_len(&mut self) -> CodecResult<Option<u64>> {
        let len = self.file.len().map_err(|_| {
            CodecError::new(
                CodecErrorKind::IoError,
                "オーディオ入力ファイルサイズの取得に失敗しました",
            )
        })?;
        Ok(Some(len))
    }
}

/// `dotrs::System::IO::File` をラップする書き込み・シークアダプタです。
#[cfg(feature = "fs")]
pub struct FileWriter {
    file: File,
}

#[cfg(feature = "fs")]
fn create_file_writer_path(path: Path<'_>) -> CodecResult<FileWriter> {
    let file = File::create(path).map_err(|_| {
        CodecError::new(
            CodecErrorKind::IoError,
            "オーディオ出力ファイルの作成に失敗しました",
        )
    })?;
    Ok(FileWriter { file })
}

#[cfg(feature = "fs")]
impl FileWriter {
    /// 指定パスのファイルを新規作成（上書き）して開きます。
    pub fn create(path: impl AsPath) -> CodecResult<Self> {
        create_file_writer_path(path.as_path())
    }

    /// 既存の `File` ハンドルから構築します。
    pub const fn from_file(file: File) -> Self {
        Self { file }
    }
}

#[cfg(feature = "fs")]
impl CodecWrite for FileWriter {
    fn write_all_bytes(&mut self, data: &[u8]) -> CodecResult<()> {
        self.file.write_all(data).map_err(|_| {
            CodecError::new(
                CodecErrorKind::IoError,
                "オーディオ出力ファイルへの書き込みに失敗しました",
            )
        })
    }

    fn flush_bytes(&mut self) -> CodecResult<()> {
        self.file.flush().map_err(|_| {
            CodecError::new(
                CodecErrorKind::IoError,
                "オーディオ出力ファイルのフラッシュに失敗しました",
            )
        })
    }
}

#[cfg(feature = "fs")]
impl CodecSeek for FileWriter {
    fn position(&mut self) -> CodecResult<u64> {
        self.file.stream_position().map_err(|_| {
            CodecError::new(
                CodecErrorKind::IoError,
                "オーディオ出力ファイルの現在位置取得に失敗しました",
            )
        })
    }

    fn seek_abs(&mut self, pos: u64) -> CodecResult<u64> {
        self.file.seek(SeekFrom::Start(pos)).map_err(|_| {
            CodecError::new(
                CodecErrorKind::IoError,
                "オーディオ出力ファイルのシークに失敗しました",
            )
        })
    }

    fn stream_len(&mut self) -> CodecResult<Option<u64>> {
        let len = self.file.len().map_err(|_| {
            CodecError::new(
                CodecErrorKind::IoError,
                "オーディオ出力ファイルサイズの取得に失敗しました",
            )
        })?;
        Ok(Some(len))
    }
}
