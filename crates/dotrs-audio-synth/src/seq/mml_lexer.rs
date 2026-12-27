use alloc::vec::Vec;

use crate::seq::quota::{MmlErrorKind, MmlParseError, SequencerQuota};
use crate::seq::score::TrackTarget;

/// バイト列上のカーソル位置（1 始まり行・列追跡、添字・範囲スライスゼロ）です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CursorPos {
    pub(crate) pos: usize,
    pub(crate) line: u32,
    pub(crate) column: u32,
}

/// 事前解決済みのリピート区間 `[ ... : ... ]N` 情報です。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RepeatSpan {
    pub(crate) open_pos: usize,
    pub(crate) after_open: CursorPos,
    pub(crate) colon_pos: Option<usize>,
    pub(crate) close_pos: usize,
    pub(crate) after_close: CursorPos,
    pub(crate) iterations: u32,
}

/// UTF-8 境界パニックの余地がない `&[u8]` ベース MML レキサカーソルです。
#[derive(Clone, Copy)]
pub(crate) struct ByteCursor<'a> {
    bytes: &'a [u8],
    pub(crate) pos: usize,
    pub(crate) line: u32,
    pub(crate) column: u32,
}

impl<'a> ByteCursor<'a> {
    pub(crate) const fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
            column: 1,
        }
    }

    pub(crate) const fn snapshot(&self) -> CursorPos {
        CursorPos {
            pos: self.pos,
            line: self.line,
            column: self.column,
        }
    }

    pub(crate) fn restore(&mut self, snap: CursorPos) {
        self.pos = snap.pos;
        self.line = snap.line;
        self.column = snap.column;
    }

    pub(crate) const fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    pub(crate) fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    pub(crate) fn peek_at(&self, offset: usize) -> Option<u8> {
        let idx = self.pos.checked_add(offset)?;
        self.bytes.get(idx).copied()
    }

    pub(crate) fn advance(&mut self) -> Option<u8> {
        let b = self.bytes.get(self.pos).copied()?;
        self.pos = self.pos.saturating_add(1);
        if b == b'\n' {
            self.line = self.line.saturating_add(1);
            self.column = 1;
        } else if (b & 0xC0) != 0x80 {
            self.column = self.column.saturating_add(1);
        }
        Some(b)
    }

    pub(crate) fn err_here(&self, kind: MmlErrorKind, track_index: usize) -> MmlParseError {
        MmlParseError::new(kind, track_index, self.line, self.column, self.pos)
    }

    pub(crate) fn err_at(kind: MmlErrorKind, track_index: usize, snap: CursorPos) -> MmlParseError {
        MmlParseError::new(kind, track_index, snap.line, snap.column, snap.pos)
    }

    /// 空白・小節線 `|`・`;` コメント・`//` コメントを読み飛ばします。
    pub(crate) fn skip_trivia(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'|') {
                let _ = self.advance();
                continue;
            }
            if b == b';' {
                while let Some(cb) = self.advance() {
                    if cb == b'\n' {
                        break;
                    }
                }
                continue;
            }
            if b == b'/' && self.peek_at(1) == Some(b'/') {
                while let Some(cb) = self.advance() {
                    if cb == b'\n' {
                        break;
                    }
                }
                continue;
            }
            break;
        }
    }

    /// 水平空白（タブ・スペース）のみ読み飛ばします。
    pub(crate) fn skip_hws(&mut self) {
        while let Some(b) = self.peek() {
            if b == b' ' || b == b'\t' {
                let _ = self.advance();
            } else {
                break;
            }
        }
    }

    /// 任意の 10 進符号なし整数を読み取ります（桁なしなら `Ok(None)`）。
    pub(crate) fn read_optional_u32(
        &mut self,
        track_index: usize,
    ) -> Result<Option<u32>, MmlParseError> {
        let snap = self.snapshot();
        let mut saw_digit = false;
        let mut value = 0u32;
        while let Some(b) = self.peek() {
            if !b.is_ascii_digit() {
                break;
            }
            saw_digit = true;
            let digit = (b - b'0') as u32;
            value = value
                .checked_mul(10)
                .and_then(|v| v.checked_add(digit))
                .ok_or_else(|| Self::err_at(MmlErrorKind::InvalidNumber, track_index, snap))?;
            let _ = self.advance();
        }
        if saw_digit { Ok(Some(value)) } else { Ok(None) }
    }

    /// 必須の 10 進符号なし整数を読み取ります。
    pub(crate) fn read_required_u32(&mut self, track_index: usize) -> Result<u32, MmlParseError> {
        let snap = self.snapshot();
        match self.read_optional_u32(track_index)? {
            Some(v) => Ok(v),
            None => Err(Self::err_at(MmlErrorKind::InvalidNumber, track_index, snap)),
        }
    }

    /// 必須の 10 進符号付き整数を読み取ります（先頭 `+`/`-` 対応）。
    pub(crate) fn read_required_i32(&mut self, track_index: usize) -> Result<i32, MmlParseError> {
        let snap = self.snapshot();
        let negative = match self.peek() {
            Some(b'-') => {
                let _ = self.advance();
                true
            }
            Some(b'+') => {
                let _ = self.advance();
                false
            }
            _ => false,
        };
        let mag = self.read_required_u32(track_index)?;
        if negative {
            let signed = i64::from(mag)
                .checked_neg()
                .ok_or_else(|| Self::err_at(MmlErrorKind::InvalidNumber, track_index, snap))?;
            i32::try_from(signed)
                .map_err(|_| Self::err_at(MmlErrorKind::InvalidNumber, track_index, snap))
        } else {
            i32::try_from(mag)
                .map_err(|_| Self::err_at(MmlErrorKind::InvalidNumber, track_index, snap))
        }
    }

    /// 音長トークン（分母 `1..=192`、または `%<ticks>`、省略時は既定値）＋任意付点を解決します。
    pub(crate) fn read_duration_ticks(
        &mut self,
        ppqn: u32,
        default_ticks: u64,
        track_index: usize,
    ) -> Result<u64, MmlParseError> {
        let snap = self.snapshot();
        let mut base = if self.peek() == Some(b'%') {
            let _ = self.advance();
            let raw = self.read_required_u32(track_index)?;
            if raw == 0 {
                return Err(Self::err_at(
                    MmlErrorKind::InvalidNoteLength,
                    track_index,
                    snap,
                ));
            }
            u64::from(raw)
        } else if let Some(denom) = self.read_optional_u32(track_index)? {
            if denom == 0 || denom > 192 {
                return Err(Self::err_at(
                    MmlErrorKind::InvalidNoteLength,
                    track_index,
                    snap,
                ));
            }
            let whole_ticks = u64::from(ppqn)
                .checked_mul(4)
                .ok_or_else(|| Self::err_at(MmlErrorKind::ArithmeticOverflow, track_index, snap))?;
            (whole_ticks / u64::from(denom)).max(1)
        } else {
            default_ticks
        };

        let mut add = base / 2;
        while self.peek() == Some(b'.') {
            let _ = self.advance();
            if add > 0 {
                base = base.checked_add(add).ok_or_else(|| {
                    Self::err_at(MmlErrorKind::ArithmeticOverflow, track_index, snap)
                })?;
                add /= 2;
            }
        }
        Ok(base.max(1))
    }

    /// トラック識別子文字列（大文字小文字不問）を `TrackTarget` へ変換します。
    pub(crate) fn resolve_track_ident(ident: &[u8]) -> Option<TrackTarget> {
        if ident.eq_ignore_ascii_case(b"P1") {
            return Some(TrackTarget::ChiptunePulse1);
        }
        if ident.eq_ignore_ascii_case(b"P2") {
            return Some(TrackTarget::ChiptunePulse2);
        }
        if ident.eq_ignore_ascii_case(b"TRI") {
            return Some(TrackTarget::ChiptuneTriangle);
        }
        if ident.eq_ignore_ascii_case(b"NOISE") {
            return Some(TrackTarget::ChiptuneNoise);
        }
        if ident.eq_ignore_ascii_case(b"DPCM") {
            return Some(TrackTarget::ChiptuneDpcm);
        }
        if ident.len() == 2
            && let Some(&first) = ident.first()
            && first.eq_ignore_ascii_case(&b'S')
            && let Some(&second) = ident.get(1)
            && (b'1'..=b'8').contains(&second)
        {
            return Some(TrackTarget::SynthSlot(second - b'1'));
        }
        None
    }

    /// 現在位置が `<ident>:` のトラックヘッダなら消費して返します。
    pub(crate) fn try_read_track_header(
        &mut self,
        allow_single_letter_unknown: bool,
        track_index: usize,
    ) -> Result<Option<TrackTarget>, MmlParseError> {
        let snap = self.snapshot();
        let Some(first) = self.peek() else {
            return Ok(None);
        };
        if !first.is_ascii_alphabetic() {
            return Ok(None);
        }
        let mut buf = [0u8; 16];
        let mut len = 0usize;
        let mut temp = *self;
        while let Some(b) = temp.peek() {
            if b.is_ascii_alphanumeric() || b == b'_' {
                if let Some(slot) = buf.get_mut(len) {
                    *slot = b;
                    len = len.saturating_add(1);
                } else {
                    return Ok(None);
                }
                let _ = temp.advance();
            } else {
                break;
            }
        }
        if temp.peek() != Some(b':') {
            return Ok(None);
        }
        let _ = temp.advance();
        let Some(ident) = buf.get(..len) else {
            return Ok(None);
        };
        if let Some(target) = Self::resolve_track_ident(ident) {
            *self = temp;
            return Ok(Some(target));
        }
        if !allow_single_letter_unknown && len == 1 {
            return Ok(None);
        }
        Err(Self::err_at(
            MmlErrorKind::UnknownTrackHeader,
            track_index,
            snap,
        ))
    }

    /// `@ch <ident>` 用の識別子を読み取って `TrackTarget` へ変換します。
    pub(crate) fn read_track_ident_target(
        &mut self,
        track_index: usize,
    ) -> Result<TrackTarget, MmlParseError> {
        self.skip_hws();
        let snap = self.snapshot();
        let mut buf = [0u8; 16];
        let mut len = 0usize;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'_' {
                if let Some(slot) = buf.get_mut(len) {
                    *slot = b;
                    len = len.saturating_add(1);
                } else {
                    return Err(Self::err_at(
                        MmlErrorKind::UnknownTrackHeader,
                        track_index,
                        snap,
                    ));
                }
                let _ = self.advance();
            } else {
                break;
            }
        }
        let Some(ident) = buf.get(..len) else {
            return Err(Self::err_at(
                MmlErrorKind::UnknownTrackHeader,
                track_index,
                snap,
            ));
        };
        Self::resolve_track_ident(ident)
            .ok_or_else(|| Self::err_at(MmlErrorKind::UnknownTrackHeader, track_index, snap))
    }

    /// 連続した小文字 ASCII 識別子（最大 12 バイト）を小文字化して返します。
    pub(crate) fn read_ascii_word_lower(&mut self) -> ([u8; 12], usize) {
        let mut buf = [0u8; 12];
        let mut len = 0usize;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphabetic() {
                if let Some(slot) = buf.get_mut(len) {
                    *slot = b.to_ascii_lowercase();
                    len = len.saturating_add(1);
                } else {
                    break;
                }
                let _ = self.advance();
            } else {
                break;
            }
        }
        (buf, len)
    }

    /// `,` 区切りの第 2 引数以降がある場合にカンマと水平空白を消費します。
    pub(crate) fn consume_comma(&mut self, track_index: usize) -> Result<(), MmlParseError> {
        self.skip_hws();
        if self.peek() == Some(b',') {
            let _ = self.advance();
            self.skip_hws();
            Ok(())
        } else {
            Err(self.err_here(MmlErrorKind::InvalidParameter, track_index))
        }
    }
}

struct OpenRepeatEntry {
    open_snap: CursorPos,
    after_open: CursorPos,
    colon_pos: Option<usize>,
}

/// 明示的スタックで非再帰に `[ ... : ... ]N` の対応表を構築・検証します。
pub(crate) fn prematch_repeat_spans(
    src: &str,
    quota: &SequencerQuota,
) -> Result<Vec<RepeatSpan>, MmlParseError> {
    let mut cursor = ByteCursor::new(src);
    let mut stack: Vec<OpenRepeatEntry> = Vec::new();
    let mut spans: Vec<RepeatSpan> = Vec::new();

    loop {
        cursor.skip_trivia();
        let Some(b) = cursor.peek() else {
            break;
        };
        if b == b'[' {
            let open_snap = cursor.snapshot();
            let _ = cursor.advance();
            let next_depth = stack.len().saturating_add(1);
            if next_depth > quota.max_mml_loop_depth() {
                return Err(ByteCursor::err_at(
                    MmlErrorKind::LoopDepthExceeded,
                    0,
                    open_snap,
                ));
            }
            stack.push(OpenRepeatEntry {
                open_snap,
                after_open: cursor.snapshot(),
                colon_pos: None,
            });
            continue;
        }
        if b == b']' {
            let close_snap = cursor.snapshot();
            let _ = cursor.advance();
            let Some(entry) = stack.pop() else {
                return Err(ByteCursor::err_at(
                    MmlErrorKind::UnmatchedRepeatEnd,
                    0,
                    close_snap,
                ));
            };
            let iter_snap = cursor.snapshot();
            let iterations = match cursor.read_optional_u32(0)? {
                Some(n) => n,
                None => 2,
            };
            if iterations == 0 {
                return Err(ByteCursor::err_at(
                    MmlErrorKind::InvalidParameter,
                    0,
                    iter_snap,
                ));
            }
            if iterations > quota.max_mml_loop_iterations() {
                return Err(ByteCursor::err_at(
                    MmlErrorKind::LoopIterationsExceeded,
                    0,
                    iter_snap,
                ));
            }
            spans.push(RepeatSpan {
                open_pos: entry.open_snap.pos,
                after_open: entry.after_open,
                colon_pos: entry.colon_pos,
                close_pos: close_snap.pos,
                after_close: cursor.snapshot(),
                iterations,
            });
            continue;
        }
        if b == b':' {
            let colon_pos = cursor.pos;
            if let Some(top) = stack.last_mut()
                && top.colon_pos.is_none()
            {
                top.colon_pos = Some(colon_pos);
            }
            let _ = cursor.advance();
            continue;
        }
        let _ = cursor.advance();
    }

    if let Some(unclosed) = stack.pop() {
        return Err(ByteCursor::err_at(
            MmlErrorKind::UnclosedRepeatBracket,
            0,
            unclosed.open_snap,
        ));
    }
    Ok(spans)
}
