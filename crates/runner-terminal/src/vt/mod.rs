//! Safe, Runner-owned wrapper around `ghostty-vt-sys` (`libghostty-vt` `vt-1.0.2`).
//!
//! All `libghostty-vt` FFI handles are single-owner (`!Send` / `!Sync`) and stay
//! strictly internal to `runner-terminal`.

pub(crate) mod encode;
pub(crate) mod render;
pub(crate) mod search;
pub(crate) mod terminal;

#[cfg(test)]
mod tests;

use std::ffi::c_void;
use std::fmt;
use std::io::Cursor;
use std::panic::{self, AssertUnwindSafe};
use std::slice;
use std::sync::Once;

use ghostty_vt_sys as sys;

pub(crate) use encode::{
    encode_color_scheme_report, encode_focus, encode_paste, encode_size_report, paste_is_safe,
    KeyEncoder, MouseEncoder, SizeReportStyle,
};
pub(crate) use render::{RenderColors, RenderCursorInfo, RenderDirty, RenderRow, RenderState};
pub(crate) use search::{Search, SearchScroll, SearchStatus};
pub(crate) use terminal::{
    ActiveScreen, CellContentTag, CellInfo, CellWide, ClipboardLocation, ColorScheme, FormatKind,
    FormatOptions, GridPointTag, GridRef, ProgramStatusKind, ProgramStatusState, PromptKind,
    RawProgramStatus, RawSelection, RowInfo, ScrollViewport, Scrollbar, SelectionAdjust,
    SelectionOrder, SemanticPromptEvent, SemanticPromptKind, SnapshotDecodeOptions, Style,
    StyleColor, Terminal, TerminalConfig, TerminalEffect, TrackedGridRef,
};

pub(crate) const STYLE_FLAG_BOLD: u16 = 1 << 0;
pub(crate) const STYLE_FLAG_ITALIC: u16 = 1 << 1;
pub(crate) const STYLE_FLAG_FAINT: u16 = 1 << 2;
pub(crate) const STYLE_FLAG_BLINK: u16 = 1 << 3;
pub(crate) const STYLE_FLAG_INVERSE: u16 = 1 << 4;
pub(crate) const STYLE_FLAG_INVISIBLE: u16 = 1 << 5;
pub(crate) const STYLE_FLAG_STRIKETHROUGH: u16 = 1 << 6;
pub(crate) const STYLE_FLAG_OVERLINE: u16 = 1 << 7;
pub(crate) const STYLE_UNDERLINE_MASK: u16 = 0x7 << (sys::GHOSTTY_STYLE_UNDERLINE_SHIFT as u16);

#[inline]
pub(crate) const fn style_underline(flags: u16) -> u32 {
    ((flags & STYLE_UNDERLINE_MASK) >> (sys::GHOSTTY_STYLE_UNDERLINE_SHIFT as u16)) as u32
}

/// Pack a DEC private mode (`?`-prefixed) into `GhosttyMode`.
#[inline]
pub(crate) const fn dec_mode(value: u16) -> sys::GhosttyMode {
    value & 0x7FFF
}

/// Pack an ANSI mode into `GhosttyMode`.
#[inline]
pub(crate) const fn ansi_mode(value: u16) -> sys::GhosttyMode {
    (value & 0x7FFF) | (1 << 15)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum VtError {
    OutOfMemory,
    InvalidValue,
    OutOfSpace,
    NoValue,
    IoError,
    LimitExceeded,
    Rejected,
    Unsupported,
    Unknown(i32),
}

impl fmt::Display for VtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfMemory => f.write_str("libghostty-vt: out of memory"),
            Self::InvalidValue => f.write_str("libghostty-vt: invalid value"),
            Self::OutOfSpace => f.write_str("libghostty-vt: buffer too small"),
            Self::NoValue => f.write_str("libghostty-vt: no value"),
            Self::IoError => f.write_str("libghostty-vt: I/O error"),
            Self::LimitExceeded => f.write_str("libghostty-vt: limit exceeded"),
            Self::Rejected => f.write_str("libghostty-vt: rejected"),
            Self::Unsupported => f.write_str("libghostty-vt: unsupported"),
            Self::Unknown(code) => write!(f, "libghostty-vt: error {code}"),
        }
    }
}

impl std::error::Error for VtError {}

pub(crate) type Result<T> = std::result::Result<T, VtError>;

#[inline]
pub(crate) fn check(rc: sys::GhosttyResult) -> Result<()> {
    match rc {
        sys::GHOSTTY_SUCCESS => Ok(()),
        sys::GHOSTTY_OUT_OF_MEMORY => Err(VtError::OutOfMemory),
        sys::GHOSTTY_INVALID_VALUE => Err(VtError::InvalidValue),
        sys::GHOSTTY_OUT_OF_SPACE => Err(VtError::OutOfSpace),
        sys::GHOSTTY_NO_VALUE => Err(VtError::NoValue),
        sys::GHOSTTY_IO_ERROR => Err(VtError::IoError),
        sys::GHOSTTY_LIMIT_EXCEEDED => Err(VtError::LimitExceeded),
        sys::GHOSTTY_REJECTED => Err(VtError::Rejected),
        sys::GHOSTTY_UNSUPPORTED => Err(VtError::Unsupported),
        other => Err(VtError::Unknown(other)),
    }
}

static SYS_INIT: Once = Once::new();

/// Install process-global `libghostty-vt` system callbacks (PNG decode and
/// `tracing` logging) once before creating any terminal handle.
pub(crate) fn init_sys() {
    SYS_INIT.call_once(|| unsafe {
        let png_cb: unsafe extern "C" fn(
            *mut c_void,
            *const sys::GhosttyAllocator,
            *const u8,
            usize,
            *mut sys::GhosttySysImage,
        ) -> bool = sys_decode_png;
        let rc = sys::ghostty_sys_set(sys::GHOSTTY_SYS_OPT_DECODE_PNG, png_cb as *const c_void);
        debug_assert_eq!(
            rc,
            sys::GHOSTTY_SUCCESS,
            "install libghostty-vt PNG decoder"
        );

        let log_cb: unsafe extern "C" fn(
            *mut c_void,
            sys::GhosttySysLogLevel,
            *const u8,
            usize,
            *const u8,
            usize,
        ) = sys_log;
        let rc = sys::ghostty_sys_set(sys::GHOSTTY_SYS_OPT_LOG, log_cb as *const c_void);
        debug_assert_eq!(rc, sys::GHOSTTY_SUCCESS, "install libghostty-vt logger");
    });
}

/// Returns the terminal display width (`0`, `1`, or `2`) of a Unicode scalar
/// value using `libghostty-vt`'s own width tables.
#[inline]
pub(crate) fn codepoint_width(ch: char) -> u8 {
    unsafe { sys::ghostty_unicode_codepoint_width(ch as u32) }
}

unsafe extern "C" fn sys_decode_png(
    _userdata: *mut c_void,
    allocator: *const sys::GhosttyAllocator,
    data: *const u8,
    data_len: usize,
    out: *mut sys::GhosttySysImage,
) -> bool {
    if data.is_null() || data_len == 0 || out.is_null() {
        return false;
    }
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        let bytes = unsafe { slice::from_raw_parts(data, data_len) };
        let (width, height, rgba) = decode_png_rgba8(bytes)?;
        let len = rgba.len();
        let dst = unsafe { sys::ghostty_alloc(allocator, len) };
        if dst.is_null() {
            return None;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(rgba.as_ptr(), dst, len);
            *out = sys::GhosttySysImage {
                width,
                height,
                data: dst,
                data_len: len,
            };
        }
        Some(())
    }));
    matches!(result, Ok(Some(())))
}

fn decode_png_rgba8(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;
    let output_size = reader.output_buffer_size()?;
    let mut raw = vec![0u8; output_size];
    let info = reader.next_frame(&mut raw).ok()?;
    if info.bit_depth != png::BitDepth::Eight || info.width == 0 || info.height == 0 {
        return None;
    }
    let pixels = (info.width as usize).checked_mul(info.height as usize)?;
    let rgba_len = pixels.checked_mul(4)?;
    let frame = &raw[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => {
            if frame.len() != rgba_len {
                return None;
            }
            frame.to_vec()
        }
        png::ColorType::Rgb => {
            if frame.len() != pixels.checked_mul(3)? {
                return None;
            }
            let mut out = Vec::with_capacity(rgba_len);
            for &[r, g, b] in frame.as_chunks::<3>().0 {
                out.extend_from_slice(&[r, g, b, 0xFF]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            if frame.len() != pixels.checked_mul(2)? {
                return None;
            }
            let mut out = Vec::with_capacity(rgba_len);
            for &[g, a] in frame.as_chunks::<2>().0 {
                out.extend_from_slice(&[g, g, g, a]);
            }
            out
        }
        png::ColorType::Grayscale => {
            if frame.len() != pixels {
                return None;
            }
            let mut out = Vec::with_capacity(rgba_len);
            for &g in frame {
                out.extend_from_slice(&[g, g, g, 0xFF]);
            }
            out
        }
        png::ColorType::Indexed => return None,
    };
    Some((info.width, info.height, rgba))
}

unsafe extern "C" fn sys_log(
    _userdata: *mut c_void,
    level: sys::GhosttySysLogLevel,
    scope: *const u8,
    scope_len: usize,
    message: *const u8,
    message_len: usize,
) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        let scope_bytes = if scope.is_null() || scope_len == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(scope, scope_len) }
        };
        let msg_bytes = if message.is_null() || message_len == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(message, message_len) }
        };
        let scope = String::from_utf8_lossy(scope_bytes);
        let msg = String::from_utf8_lossy(msg_bytes);
        match level {
            sys::GHOSTTY_SYS_LOG_LEVEL_ERROR => {
                tracing::error!(target: "libghostty_vt", scope = %scope, "{msg}");
            }
            sys::GHOSTTY_SYS_LOG_LEVEL_WARNING => {
                tracing::warn!(target: "libghostty_vt", scope = %scope, "{msg}");
            }
            sys::GHOSTTY_SYS_LOG_LEVEL_INFO => {
                tracing::info!(target: "libghostty_vt", scope = %scope, "{msg}");
            }
            _ => {
                tracing::debug!(target: "libghostty_vt", scope = %scope, "{msg}");
            }
        }
    }));
}

pub(crate) fn take_ghostty_alloc(
    call: impl FnOnce(*mut *mut u8, *mut usize) -> sys::GhosttyResult,
) -> Result<Vec<u8>> {
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut len: usize = 0;
    check(call(&mut ptr, &mut len))?;
    if ptr.is_null() || len == 0 {
        unsafe { sys::ghostty_free(std::ptr::null(), ptr, len) };
        return Ok(Vec::new());
    }
    let out = unsafe { slice::from_raw_parts(ptr, len) }.to_vec();
    unsafe { sys::ghostty_free(std::ptr::null(), ptr, len) };
    Ok(out)
}
