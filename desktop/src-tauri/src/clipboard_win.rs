//! Win32 clipboard integration.
//!
//! A dedicated message-only window owns an `AddClipboardFormatListener`
//! registration; every change is forwarded to the async side, which reads the
//! clipboard, honours the password-manager exclusion marker and hands the
//! content to the sync engine. Remote images are written as both a registered
//! `PNG` format and `CF_DIB` / `CF_DIBV5` so WeChat, browsers and Office paste
//! them losslessly, alpha included.

use std::sync::OnceLock;

use image::{ImageEncoder, RgbaImage};
use sha2::{Digest, Sha256};
use tauri::AppHandle;
use windows::core::w;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{BI_BITFIELDS, BI_RGB};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_UNICODETEXT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW,
    TranslateMessage, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLIPBOARDUPDATE,
    WNDCLASSW,
};

#[derive(Debug, Clone)]
pub enum ClipContent {
    Text(String),
    Image {
        png: Vec<u8>,
        #[allow(dead_code)]
        source: String,
    },
}

impl ClipContent {
    pub fn hash(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        match self {
            ClipContent::Text(text) => {
                hasher.update(b"text\0");
                hasher.update(text.as_bytes());
            }
            ClipContent::Image { png, .. } => {
                hasher.update(b"image\0");
                hasher.update(png);
            }
        }
        hasher.finalize().into()
    }
}

static WAKE: OnceLock<tokio::sync::mpsc::UnboundedSender<()>> = OnceLock::new();

/// 一次系统复制往往会连续写入 PNG / CF_DIB / CF_DIBV5 等多种格式并触发多条
/// WM_CLIPBOARDUPDATE；等待连续通知静默 350ms 后再读取一次，避免同一张图重复入列。
pub const CLIPBOARD_DEBOUNCE_MS: u64 = 350;

/// 把一串通知时间戳按防抖窗口合并：每个「静默达到 debounce_ms」的窗口只产生
/// 一次读取时刻（窗口内最后一条通知的时间 + 防抖时长）。
#[cfg(test)]
pub fn debounced_trigger_times(events_ms: &[u64], debounce_ms: u64) -> Vec<u64> {
    let mut triggers = Vec::new();
    let mut iter = events_ms.iter().copied().peekable();
    while let Some(mut last) = iter.next() {
        while let Some(&next) = iter.peek() {
            if next.saturating_sub(last) < debounce_ms {
                last = next;
                iter.next();
            } else {
                break;
            }
        }
        triggers.push(last.saturating_add(debounce_ms));
    }
    triggers
}

/// Starts the hidden listener window (worker thread) and the async pump.
pub fn start(app: AppHandle) -> Result<(), String> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let _ = WAKE.set(tx);

    std::thread::Builder::new()
        .name("airloom-clipboard".to_string())
        .spawn(listener_thread)
        .map_err(|err| format!("clipboard listener spawn failed: {err}"))?;

    tauri::async_runtime::spawn(async move {
        loop {
            // 先等到本轮第一次剪贴板变化，再等待静默窗口结束。
            if rx.recv().await.is_none() {
                break;
            }
            loop {
                tokio::select! {
                    next = rx.recv() => {
                        if next.is_none() {
                            return;
                        }
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_millis(
                        CLIPBOARD_DEBOUNCE_MS,
                    )) => break,
                }
            }
            // The listener only signals; reading happens here on the async side.
            crate::state::on_local_clipboard_changed(app.clone());
        }
    });
    Ok(())
}

fn listener_thread() {
    unsafe {
        let hinstance = match GetModuleHandleW(None) {
            Ok(handle) => handle,
            Err(_) => return,
        };
        let class = w!("AirLoomClipboardListener");
        let wc = WNDCLASSW {
            hInstance: windows::Win32::Foundation::HINSTANCE(hinstance.0),
            lpszClassName: class,
            lpfnWndProc: Some(wndproc),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("AirLoom clipboard"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(windows::Win32::Foundation::HINSTANCE(hinstance.0)),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(_) => return,
        };
        if AddClipboardFormatListener(hwnd).is_err() {
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_CLIPBOARDUPDATE {
        if let Some(tx) = WAKE.get() {
            let _ = tx.send(());
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

// -- reading ---------------------------------------------------------------

fn exclusion_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) }
}

fn png_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("PNG")) }
}

/// Payload AirLoom stores in its own exclusion entry. Content carrying this
/// marker was applied by AirLoom itself, so the manual "send local clipboard"
/// command may still forward it; any other protected payload stays unreadable.
const OWN_EXCLUSION_MARKER: &[u8] = b"AirLoom";

/// Reads the current clipboard. Returns None for excluded or unsupported data.
pub fn read_local() -> Option<ClipContent> {
    read_local_with(false)
}

/// Manual "send local clipboard": like `read_local`, but it may also read
/// content AirLoom itself put on the clipboard. Content protected by another
/// application is still refused.
pub fn read_local_for_manual_send() -> Option<ClipContent> {
    read_local_with(true)
}

fn read_local_with(allow_own: bool) -> Option<ClipContent> {
    unsafe {
        OpenClipboard(None).ok()?;
        let result = read_locked(allow_own);
        let _ = CloseClipboard();
        result
    }
}

/// 剪贴板独占标记是否允许读取：AirLoom 自己写入的内容仅允许手动发送读取，
/// 后台监听必须忽略，以避免手机回写图片被误判为「图片 · 本机」。
fn exclusion_allows_read(bytes: &[u8], allow_own: bool) -> bool {
    allow_own && bytes == OWN_EXCLUSION_MARKER
}

unsafe fn read_locked(allow_own: bool) -> Option<ClipContent> {
    if let Ok(exclusion) = GetClipboardData(exclusion_format()) {
        let own = global_bytes(exclusion)
            .map(|bytes| exclusion_allows_read(&bytes, allow_own))
            .unwrap_or(false);
        if !own {
            return None;
        }
    }
    if let Ok(handle) = GetClipboardData(png_format()) {
        if let Some(bytes) = global_bytes(handle) {
            if image::load_from_memory(&bytes).is_ok() {
                return Some(ClipContent::Image {
                    png: bytes,
                    source: "image/png".to_string(),
                });
            }
        }
    }
    if let Ok(handle) = GetClipboardData(CF_DIB.0 as u32) {
        // Bound the copy before allocating: a stale or hostile DIB must not
        // make us duplicate an arbitrarily large shared-memory block.
        if let Some(raw) = global_bytes_limited(handle, MAX_DIB_INPUT_BYTES) {
            if let Some((w, h, rgba)) = dib_to_rgba(&raw) {
                if let Some(png) = encode_png(&rgba, w, h) {
                    return Some(ClipContent::Image {
                        png,
                        source: "image/bmp".to_string(),
                    });
                }
            }
        }
    }
    if let Ok(handle) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
        if let Some(bytes) = global_bytes(handle) {
            return utf16_text(&bytes).map(ClipContent::Text);
        }
    }
    None
}

fn utf16_text(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 2 {
        return None;
    }
    let mut units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    units.shrink_to_fit();
    let text = String::from_utf16(&units).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

unsafe fn global_bytes(handle: HANDLE) -> Option<Vec<u8>> {
    global_bytes_limited(handle, usize::MAX)
}

unsafe fn global_bytes_limited(handle: HANDLE, max_bytes: usize) -> Option<Vec<u8>> {
    let hglobal = HGLOBAL(handle.0);
    let pointer = GlobalLock(hglobal);
    if pointer.is_null() {
        return None;
    }
    let size = GlobalSize(hglobal);
    let bytes = if size == 0 || size > max_bytes {
        None
    } else {
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(size).is_ok() {
            bytes.extend_from_slice(std::slice::from_raw_parts(pointer as *const u8, size));
            Some(bytes)
        } else {
            None
        }
    };
    let _ = GlobalUnlock(hglobal);
    bytes
}

// -- writing ---------------------------------------------------------------

/// An HGLOBAL prepared before touching the clipboard. Until ownership is
/// handed to `SetClipboardData`, dropping this value frees the memory.
struct PreparedGlobal {
    handle: Option<HGLOBAL>,
}

impl PreparedGlobal {
    unsafe fn from_bytes(bytes: &[u8], label: &str) -> Result<Self, String> {
        let allocation_len = bytes.len().max(1);
        let hglobal = GlobalAlloc(GMEM_MOVEABLE, allocation_len)
            .map_err(|err| format!("clipboard allocate {label} failed: {err}"))?;
        let prepared = Self {
            handle: Some(hglobal),
        };
        let pointer = GlobalLock(hglobal);
        if pointer.is_null() {
            return Err(format!("clipboard lock {label} failed"));
        }
        if bytes.is_empty() {
            std::ptr::write_bytes(pointer as *mut u8, 0, allocation_len);
        } else {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer as *mut u8, bytes.len());
        }
        let _ = GlobalUnlock(hglobal);
        Ok(prepared)
    }

    fn raw(&self) -> Option<HANDLE> {
        self.handle.map(|hglobal| HANDLE(hglobal.0))
    }

    fn disarm(&mut self) {
        self.handle = None;
    }
}

impl Drop for PreparedGlobal {
    fn drop(&mut self) {
        if let Some(hglobal) = self.handle.take() {
            unsafe {
                let _ = GlobalFree(Some(hglobal));
            }
        }
    }
}

/// Transfers one prepared HGLOBAL to the clipboard. On success Windows owns
/// the memory and we disarm the guard; on failure the guard still owns it and
/// frees it on drop. The clipboard must already be open and cleared.
unsafe fn commit_owned(format: u32, label: &str, mut data: PreparedGlobal) -> Result<(), String> {
    let Some(handle) = data.raw() else {
        return Err(format!(
            "clipboard commit {label} failed: buffer already released"
        ));
    };
    SetClipboardData(format, Some(handle))
        .map(|_| data.disarm())
        .map_err(|err| {
            format!("clipboard commit {label} failed after clipboard was cleared: {err}")
        })
}

/// Applies remote text to the local clipboard.
pub fn write_text(text: &str) -> Result<(), String> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let bytes: Vec<u8> = wide.iter().flat_map(|unit| unit.to_le_bytes()).collect();
    unsafe {
        // Allocate and fill every buffer first, so allocation failure cannot
        // destroy the user's previous clipboard contents.
        let marker = PreparedGlobal::from_bytes(OWN_EXCLUSION_MARKER, "exclusion marker")?;
        let text_buffer = PreparedGlobal::from_bytes(&bytes, "text")?;
        OpenClipboard(None).map_err(|err| format!("open clipboard for text failed: {err}"))?;
        let result = (move || -> Result<(), String> {
            EmptyClipboard().map_err(|err| format!("clear clipboard for text failed: {err}"))?;
            commit_owned(exclusion_format(), "exclusion marker", marker)?;
            commit_owned(CF_UNICODETEXT.0 as u32, "text", text_buffer)?;
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

/// Applies a remote image losslessly as PNG + CF_DIB + CF_DIBV5.
/// Returns the canonical PNG bytes that were written.
pub fn write_image(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let decoded = image::load_from_memory(bytes).map_err(|err| err.to_string())?;
    let rgba: RgbaImage = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    let png = encode_png(rgba.as_raw(), width, height).ok_or("png encode failed")?;
    let dib = rgba_to_dib(rgba.as_raw(), width, height, false)
        .ok_or("CF_DIB dimensions exceed the safe clipboard image budget")?;
    let dibv5 = rgba_to_dib(rgba.as_raw(), width, height, true)
        .ok_or("CF_DIBV5 dimensions exceed the safe clipboard image budget")?;
    let png_fmt = png_format();
    let exclusion_fmt = exclusion_format();
    unsafe {
        // Prepare the exclusion marker and all three image formats before
        // clearing. If any allocation fails the guard frees only buffers that
        // Windows has not taken ownership of, and the old clipboard is intact.
        let marker = PreparedGlobal::from_bytes(OWN_EXCLUSION_MARKER, "exclusion marker")?;
        let png_buffer = PreparedGlobal::from_bytes(&png, "PNG")?;
        let dib_buffer = PreparedGlobal::from_bytes(&dib, "CF_DIB")?;
        let dibv5_buffer = PreparedGlobal::from_bytes(&dibv5, "CF_DIBV5")?;
        OpenClipboard(None).map_err(|err| format!("open clipboard for image failed: {err}"))?;
        let result = (move || -> Result<(), String> {
            EmptyClipboard().map_err(|err| format!("clear clipboard for image failed: {err}"))?;
            commit_owned(exclusion_fmt, "exclusion marker", marker)?;
            commit_owned(png_fmt, "PNG", png_buffer)?;
            commit_owned(CF_DIB.0 as u32, "CF_DIB", dib_buffer)?;
            commit_owned(CF_DIBV5.0 as u32, "CF_DIBV5", dibv5_buffer)?;
            Ok(())
        })();
        let _ = CloseClipboard();
        result?;
        Ok(png)
    }
}

/// Canonical PNG bytes `write_image` will place on the clipboard for `bytes`,
/// matching the hash of a clipboard read-back.
pub fn canonical_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let decoded = image::load_from_memory(bytes).map_err(|err| err.to_string())?;
    let rgba: RgbaImage = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    encode_png(rgba.as_raw(), width, height).ok_or_else(|| "png encode failed".to_string())
}

// -- image helpers ---------------------------------------------------------

pub fn encode_png(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(out)
}

/// Largest packed DIB we will copy out of the clipboard.
const MAX_DIB_INPUT_BYTES: usize = 128 * 1024 * 1024;
/// Hard pixel/output budget for one decode (64 MB of RGBA at the limit).
const MAX_DIB_PIXELS: u64 = 16_000_000;
const MAX_DIB_DIMENSION: u64 = 16_384;

fn read_u16(data: &[u8], at: usize) -> Option<u16> {
    let end = at.checked_add(2)?;
    let bytes: [u8; 2] = data.get(at..end)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32(data: &[u8], at: usize) -> Option<u32> {
    let end = at.checked_add(4)?;
    let bytes: [u8; 4] = data.get(at..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

#[derive(Clone, Copy)]
struct BitChannel {
    mask: u32,
    shift: u32,
    max: u32,
}

impl BitChannel {
    fn from_mask(mask: u32, bit_count: u32) -> Option<Self> {
        if mask == 0 {
            return None;
        }
        // A declared mask must fit in the pixel word.
        let word_mask = if bit_count >= 32 {
            u32::MAX
        } else {
            (1u32 << bit_count) - 1
        };
        if mask & !word_mask != 0 {
            return None;
        }
        let shift = mask.trailing_zeros();
        let max = mask >> shift;
        // Mask bits must be contiguous after shifting to bit zero.
        if max & max.wrapping_add(1) != 0 {
            return None;
        }
        Some(Self { mask, shift, max })
    }

    fn decode(&self, pixel: u32) -> u8 {
        let raw = u64::from((pixel & self.mask) >> self.shift);
        let max = u64::from(self.max);
        // Full-range scaling, rounded to nearest, e.g. 5-bit 31 -> 255.
        ((raw * 255 + max / 2) / max) as u8
    }
}

#[derive(Clone, Copy)]
struct BitFields {
    r: BitChannel,
    g: BitChannel,
    b: BitChannel,
    a: Option<BitChannel>,
}

impl BitFields {
    fn new(bit_count: u32, r: u32, g: u32, b: u32, a: u32) -> Option<Self> {
        let word_mask = if bit_count >= 32 {
            u32::MAX
        } else {
            (1u32 << bit_count) - 1
        };
        let mut seen = 0u32;
        for mask in [r, g, b, a] {
            if mask & !word_mask != 0 || (mask != 0 && seen & mask != 0) {
                return None;
            }
            seen |= mask;
        }
        Some(Self {
            r: BitChannel::from_mask(r, bit_count)?,
            g: BitChannel::from_mask(g, bit_count)?,
            b: BitChannel::from_mask(b, bit_count)?,
            a: if a == 0 {
                None
            } else {
                Some(BitChannel::from_mask(a, bit_count)?)
            },
        })
    }

    fn decode(&self, pixel: u32) -> (u8, u8, u8, u8) {
        (
            self.r.decode(pixel),
            self.g.decode(pixel),
            self.b.decode(pixel),
            self.a.map_or(255, |alpha| alpha.decode(pixel)),
        )
    }
}

/// Decodes a packed DIB (BITMAPINFOHEADER, optionally BITMAPV5HEADER) to RGBA.
///
/// The buffer and every header field come from another application, so all
/// offset/stride/size arithmetic is checked and both input and output are
/// bounded before allocating.
fn dib_to_rgba(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if data.len() < 40 || data.len() > MAX_DIB_INPUT_BYTES {
        return None;
    }
    let header_size = usize::try_from(read_u32(data, 0)?).ok()?;
    if header_size < 40 || header_size > data.len() {
        return None;
    }
    let raw_width = read_u32(data, 4)? as i32;
    let raw_height = read_u32(data, 8)? as i32;
    let bit_count = read_u16(data, 14)?;
    let compression = read_u32(data, 16)?;
    let clr_used = usize::try_from(read_u32(data, 32)?).ok()?;
    if raw_width <= 0 || raw_height == 0 {
        return None;
    }
    let width = raw_width as u32;
    let width_u64 = u64::from(width);
    let top_down = raw_height < 0;
    let height = raw_height.unsigned_abs();
    let height_u64 = u64::from(height);
    if width_u64 > MAX_DIB_DIMENSION || height_u64 > MAX_DIB_DIMENSION {
        return None;
    }
    let pixel_count = width_u64.checked_mul(height_u64)?;
    if pixel_count > MAX_DIB_PIXELS {
        return None;
    }
    if !matches!(bit_count, 1 | 4 | 8 | 16 | 24 | 32) {
        return None;
    }
    let is_bitfields = compression == BI_BITFIELDS.0;
    if compression != BI_RGB.0 && !is_bitfields {
        // BI_JPEG/BI_PNG and unknown formats are not safe to parse here.
        return None;
    }
    if is_bitfields && !matches!(bit_count, 16 | 32) {
        return None;
    }

    let mut pixel_offset = header_size;
    let fields = if is_bitfields {
        let (r_mask, g_mask, b_mask, a_mask) = if header_size == 40 {
            // BITMAPINFOHEADER stores three color masks immediately after the
            // header when the pixels are BI_BITFIELDS.
            pixel_offset = header_size.checked_add(12)?;
            (
                read_u32(data, 40)?,
                read_u32(data, 44)?,
                read_u32(data, 48)?,
                0,
            )
        } else if header_size >= 52 {
            // V2/V3/V4/V5 headers contain their masks inside the header.
            // Only V3 and later have an alpha mask field.
            (
                read_u32(data, 40)?,
                read_u32(data, 44)?,
                read_u32(data, 48)?,
                if header_size >= 56 {
                    read_u32(data, 52)?
                } else {
                    0
                },
            )
        } else {
            return None;
        };
        Some(BitFields::new(
            u32::from(bit_count),
            r_mask,
            g_mask,
            b_mask,
            a_mask,
        )?)
    } else {
        match bit_count {
            16 => Some(BitFields::new(
                16,
                0x0000_7C00,
                0x0000_03E0,
                0x0000_001F,
                0,
            )?),
            32 => Some(BitFields::new(
                32,
                0x00FF_0000,
                0x0000_FF00,
                0x0000_00FF,
                0xFF00_0000,
            )?),
            _ => None,
        }
    };

    let palette_len = match bit_count {
        1 | 4 | 8 => {
            let max_entries = 1usize.checked_shl(u32::from(bit_count))?;
            if clr_used == 0 {
                max_entries
            } else if clr_used <= max_entries {
                clr_used
            } else {
                return None;
            }
        }
        16 | 24 | 32 => 0,
        _ => return None,
    };
    let palette_at = pixel_offset;
    let palette_bytes = palette_len.checked_mul(4)?;
    let palette_end = palette_at.checked_add(palette_bytes)?;
    if palette_len > 0 && palette_end > data.len() {
        return None;
    }
    // For palettized DIBs the packed pixel array follows the color table.
    pixel_offset = palette_end;

    let width_usize = usize::try_from(width).ok()?;
    let height_usize = usize::try_from(height).ok()?;
    let bits_per_row = width_usize.checked_mul(usize::from(bit_count))?;
    let stride = bits_per_row
        .checked_add(31)?
        .checked_div(32)?
        .checked_mul(4)?;
    let image_bytes = stride.checked_mul(height_usize)?;
    let needed = pixel_offset.checked_add(image_bytes)?;
    if needed > data.len() {
        return None;
    }
    let rgba_len = usize::try_from(pixel_count.checked_mul(4)?).ok()?;
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(rgba_len).ok()?;
    rgba.resize(rgba_len, 0);

    for row in 0..height_usize {
        let src_row = if top_down {
            row
        } else {
            height_usize.checked_sub(1)?.checked_sub(row)?
        };
        let row_start = pixel_offset.checked_add(src_row.checked_mul(stride)?)?;
        for column in 0..width_usize {
            let bit_index = column.checked_mul(usize::from(bit_count))?;
            let byte_at = row_start.checked_add(bit_index / 8)?;
            let (r, g, b, a) = match bit_count {
                32 => {
                    let pixel = read_u32(data, byte_at)?;
                    fields?.decode(pixel)
                }
                24 => {
                    let pixel = data.get(byte_at..byte_at.checked_add(3)?)?;
                    (pixel[2], pixel[1], pixel[0], 255)
                }
                16 => {
                    let pixel = u32::from(read_u16(data, byte_at)?);
                    fields?.decode(pixel)
                }
                1 | 4 | 8 => {
                    let byte = *data.get(byte_at)?;
                    let index = match bit_count {
                        8 => usize::from(byte),
                        4 => {
                            let shift = if bit_index % 8 == 0 { 4 } else { 0 };
                            usize::from((byte >> shift) & 0x0f)
                        }
                        _ => usize::from((byte >> (7 - (bit_index % 8))) & 1),
                    };
                    if index >= palette_len {
                        return None;
                    }
                    let at = palette_at.checked_add(index.checked_mul(4)?)?;
                    let entry = data.get(at..at.checked_add(4)?)?;
                    (entry[2], entry[1], entry[0], 255)
                }
                _ => return None,
            };
            let at = row
                .checked_mul(width_usize)?
                .checked_add(column)?
                .checked_mul(4)?;
            let pixel = rgba.get_mut(at..at.checked_add(4)?)?;
            pixel.copy_from_slice(&[r, g, b, a]);
        }
    }
    // Windows often stores opaque DIBs with an all-zero alpha channel; only
    // trust alpha when at least one pixel carries a non-zero value.
    if rgba.chunks_exact(4).all(|pixel| pixel[3] == 0) {
        for pixel in rgba.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
    }
    Some((width, height, rgba))
}

fn dib_output_pixels(width: u32, height: u32) -> Option<u64> {
    if width == 0
        || height == 0
        || u64::from(width) > MAX_DIB_DIMENSION
        || u64::from(height) > MAX_DIB_DIMENSION
    {
        return None;
    }
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    (pixels <= MAX_DIB_PIXELS).then_some(pixels)
}

fn rgba_to_dib(rgba: &[u8], width: u32, height: u32, v5: bool) -> Option<Vec<u8>> {
    let pixels = dib_output_pixels(width, height)?;
    let expected = usize::try_from(pixels.checked_mul(4)?).ok()?;
    if rgba.len() != expected {
        return None;
    }
    let header = if v5 { 124usize } else { 40usize };
    let stride = usize::try_from(width).ok()?.checked_mul(4)?;
    let image_bytes = stride.checked_mul(usize::try_from(height).ok()?)?;
    let total = header.checked_add(image_bytes)?;
    let image_bytes_u32 = u32::try_from(image_bytes).ok()?;
    let mut out = Vec::new();
    out.try_reserve_exact(total).ok()?;
    out.resize(total, 0);
    let write_u16 = |out: &mut [u8], at: usize, value: u16| {
        out[at..at + 2].copy_from_slice(&value.to_le_bytes());
    };
    let write_u32 = |out: &mut [u8], at: usize, value: u32| {
        out[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    write_u32(&mut out, 0, header as u32);
    write_u32(&mut out, 4, width);
    write_u32(&mut out, 8, height);
    write_u16(&mut out, 12, 1);
    write_u16(&mut out, 14, 32);
    write_u32(&mut out, 16, if v5 { BI_BITFIELDS.0 } else { BI_RGB.0 });
    write_u32(&mut out, 20, image_bytes_u32);
    write_u32(&mut out, 24, 2835);
    write_u32(&mut out, 28, 2835);
    if v5 {
        write_u32(&mut out, 40, 0x00FF_0000);
        write_u32(&mut out, 44, 0x0000_FF00);
        write_u32(&mut out, 48, 0x0000_00FF);
        write_u32(&mut out, 52, 0xFF00_0000);
        write_u32(&mut out, 56, 0x7352_4742); // LCS_sRGB
    }
    let width_usize = usize::try_from(width).ok()?;
    let height_usize = usize::try_from(height).ok()?;
    for row in 0..height_usize {
        let src_row = height_usize.checked_sub(1)?.checked_sub(row)?;
        for column in 0..width_usize {
            let src = src_row
                .checked_mul(width_usize)?
                .checked_add(column)?
                .checked_mul(4)?;
            let dst = header
                .checked_add(row.checked_mul(stride)?)?
                .checked_add(column.checked_mul(4)?)?;
            let src_pixel = rgba.get(src..src.checked_add(4)?)?;
            let dst_pixel = out.get_mut(dst..dst.checked_add(4)?)?;
            dst_pixel[0] = src_pixel[2];
            dst_pixel[1] = src_pixel[1];
            dst_pixel[2] = src_pixel[0];
            // BI_RGB's high byte is reserved; only BITMAPV5HEADER's declared
            // alpha mask carries transparency.
            dst_pixel[3] = if v5 { src_pixel[3] } else { 255 };
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(
        header_size: u32,
        width: i32,
        height: i32,
        bit_count: u16,
        compression: u32,
        clr_used: u32,
    ) -> Vec<u8> {
        let mut data = vec![0u8; 124];
        data[0..4].copy_from_slice(&header_size.to_le_bytes());
        data[4..8].copy_from_slice(&width.to_le_bytes());
        data[8..12].copy_from_slice(&height.to_le_bytes());
        data[12..14].copy_from_slice(&1u16.to_le_bytes());
        data[14..16].copy_from_slice(&bit_count.to_le_bytes());
        data[16..20].copy_from_slice(&compression.to_le_bytes());
        data[32..36].copy_from_slice(&clr_used.to_le_bytes());
        data.truncate(header_size as usize);
        data
    }

    fn set_u32(data: &mut [u8], at: usize, value: u32) {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn rejects_truncated_and_out_of_range_headers_without_panicking() {
        assert!(dib_to_rgba(&[]).is_none());
        assert!(dib_to_rgba(&[0u8; 39]).is_none());
        assert!(dib_to_rgba(&[0xFFu8; 40]).is_none());
        // A valid header with no pixel bytes left must be rejected.
        assert!(dib_to_rgba(&header(40, 1, 1, 24, BI_RGB.0, 0)).is_none());
        // A row needs four bytes including padding; only two are present.
        let mut short_row = header(40, 2, 1, 24, BI_RGB.0, 0);
        short_row.extend_from_slice(&[1, 2]);
        assert!(dib_to_rgba(&short_row).is_none());
        assert!(dib_to_rgba(&header(0, 1, 1, 24, BI_RGB.0, 0)).is_none());
    }

    #[test]
    fn rejects_dimension_pixel_and_palette_budgets() {
        assert!(dib_to_rgba(&header(40, 0, 1, 24, BI_RGB.0, 0)).is_none());
        assert!(dib_to_rgba(&header(40, 1, 0, 24, BI_RGB.0, 0)).is_none());
        assert!(dib_to_rgba(&header(40, 1, i32::MIN, 24, BI_RGB.0, 0)).is_none());
        assert!(dib_to_rgba(&header(40, -1, 1, 24, BI_RGB.0, 0)).is_none());
        assert!(dib_to_rgba(&header(40, i32::MAX, 1, 24, BI_RGB.0, 0)).is_none());
        assert!(dib_to_rgba(&header(40, 16_384, 16_384, 32, BI_RGB.0, 0)).is_none());
        let mut too_much = header(40, 1, 1, 8, BI_RGB.0, 300);
        too_much.resize(40 + 1200 + 4, 0);
        assert!(dib_to_rgba(&too_much).is_none());
        let mut compressed = header(40, 1, 1, 24, 5, 0);
        compressed.extend_from_slice(&[0, 0, 0, 0]);
        assert!(dib_to_rgba(&compressed).is_none());
        assert!(dib_to_rgba(&header(40, 1, 1, 24, BI_BITFIELDS.0, 0)).is_none());
    }

    #[test]
    fn decodes_bitfields_16_and_32_with_arbitrary_valid_scaling() {
        // 16-bit BI_BITFIELDS with external DWORD masks: R=5 bits at 11,
        // G=6 bits at 5, B=5 bits at 0.
        let mut data = header(40, 2, 1, 16, BI_BITFIELDS.0, 0);
        data.extend_from_slice(&0xF800u32.to_le_bytes());
        data.extend_from_slice(&0x07E0u32.to_le_bytes());
        data.extend_from_slice(&0x001Fu32.to_le_bytes());
        data.extend_from_slice(&[0x1F, 0xF8, 0xE0, 0x07]); // 0xF81F then 0x07E0
        let (w, h, rgba) = dib_to_rgba(&data).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(&rgba[0..4], &[255, 0, 255, 255]);
        assert_eq!(&rgba[4..8], &[0, 255, 0, 255]);

        // 32-bit masks need not sit at the legacy byte boundaries.
        let mut unusual = header(52, 1, 1, 32, BI_BITFIELDS.0, 0);
        set_u32(&mut unusual, 40, 0x0000_FF00);
        set_u32(&mut unusual, 44, 0x00FF_0000);
        set_u32(&mut unusual, 48, 0xFF00_0000);
        unusual.extend_from_slice(&0xAA33CC80u32.to_le_bytes());
        let (_, _, rgba) = dib_to_rgba(&unusual).unwrap();
        assert_eq!(rgba, vec![0xCC, 0x33, 0xAA, 0xFF]);
        // Invalid masks (overlap, fragmented channel, outside the pixel word)
        // are rejected. Gaps between valid channels are allowed.
        let mut overlap = header(52, 1, 1, 32, BI_BITFIELDS.0, 0);
        set_u32(&mut overlap, 40, 0x0000_FF00);
        set_u32(&mut overlap, 44, 0x0000_FF00);
        set_u32(&mut overlap, 48, 0x0000_00FF);
        overlap.extend_from_slice(&0u32.to_le_bytes());
        assert!(dib_to_rgba(&overlap).is_none());
        let mut fragmented = header(52, 1, 1, 32, BI_BITFIELDS.0, 0);
        set_u32(&mut fragmented, 40, 0x00FF_0000);
        set_u32(&mut fragmented, 44, 0x0000_00F1); // bits 0 and 4..7: not contiguous
        set_u32(&mut fragmented, 48, 0x0000_000E);
        fragmented.extend_from_slice(&0u32.to_le_bytes());
        assert!(dib_to_rgba(&fragmented).is_none());
        let mut outside = header(52, 1, 1, 16, BI_BITFIELDS.0, 0);
        set_u32(&mut outside, 40, 0x1F0000);
        set_u32(&mut outside, 44, 0x0000_07E0);
        set_u32(&mut outside, 48, 0x001F);
        outside.extend_from_slice(&0u16.to_le_bytes());
        assert!(dib_to_rgba(&outside).is_none());
    }

    #[test]
    fn decodes_32bit_alpha_and_16bit_alpha_masks() {
        let mut data = header(56, 1, 1, 32, BI_BITFIELDS.0, 0);
        set_u32(&mut data, 40, 0x0000_FF00); // R at 8..15
        set_u32(&mut data, 44, 0x00FF_0000); // G at 16..23
        set_u32(&mut data, 48, 0xFF00_0000); // B at 24..31
        set_u32(&mut data, 52, 0x0000_00FF); // A at 0..7
        data.extend_from_slice(&0xAA33_CC80u32.to_le_bytes());
        let (_, _, rgba) = dib_to_rgba(&data).unwrap();
        assert_eq!(rgba, vec![0xCC, 0x33, 0xAA, 0x80]);

        let mut argb4444 = header(56, 1, 1, 16, BI_BITFIELDS.0, 0);
        set_u32(&mut argb4444, 40, 0x0F00);
        set_u32(&mut argb4444, 44, 0x00F0);
        set_u32(&mut argb4444, 48, 0x000F);
        set_u32(&mut argb4444, 52, 0xF000);
        argb4444.extend_from_slice(&0xF8F0u16.to_le_bytes());
        argb4444.extend_from_slice(&[0, 0]); // DIB rows are DWORD-aligned
        let (_, _, rgba) = dib_to_rgba(&argb4444).unwrap();
        // A=F,R=8,G=F,B=0 become opaque white with green=255, red=136, blue=0.
        assert_eq!(rgba, vec![136, 255, 0, 255]);
    }

    #[test]
    fn decodes_legacy_rgb_palette_and_top_down_dib() {
        // BI_RGB 16-bit X1R5G5B5 uses 5-bit rounding and opaque alpha.
        let mut dib16 = header(40, 1, 1, 16, BI_RGB.0, 0);
        dib16.extend_from_slice(&0x7C00u16.to_le_bytes());
        dib16.extend_from_slice(&0u16.to_le_bytes());
        let (_, _, rgba) = dib_to_rgba(&dib16).unwrap();
        assert_eq!(rgba, vec![255, 0, 0, 255]);

        // Top-down 24-bit BGR with a padded row.
        let mut dib24 = header(40, 1, -2, 24, BI_RGB.0, 0);
        dib24.extend_from_slice(&[0, 0, 255, 0]); // red row
        dib24.extend_from_slice(&[0, 255, 0, 0]); // green row
        let (w, h, rgba) = dib_to_rgba(&dib24).unwrap();
        assert_eq!((w, h), (1, 2));
        assert_eq!(rgba, vec![255, 0, 0, 255, 0, 255, 0, 255]);

        // 8-bit palette entry is BGRA in the color table.
        let mut pal = header(40, 2, 1, 8, BI_RGB.0, 2);
        pal.extend_from_slice(&[1, 2, 3, 0, 4, 5, 6, 0]);
        pal.extend_from_slice(&[1, 0, 0, 0]);
        let (_, _, rgba) = dib_to_rgba(&pal).unwrap();
        // Row bytes select palette indices 1 then 0: [6,5,4] then [3,2,1].
        assert_eq!(rgba, vec![6, 5, 4, 255, 3, 2, 1, 255]);
    }

    #[test]
    fn debounce_collapses_one_copy_burst_and_keeps_separate_copies() {
        // 一次复制写入多种格式：连续 4 条通知只产生一次读取。
        assert_eq!(debounced_trigger_times(&[0, 12, 30, 48], 350), vec![398]);
        // 同一条链路上间隔小于 350ms 的通知继续合并。
        assert_eq!(debounced_trigger_times(&[100, 300, 600], 350), vec![950]);
        // 两次独立复制（间隔超过防抖窗口）各自触发。
        assert_eq!(
            debounced_trigger_times(&[0, 10, 20, 500, 520], 350),
            vec![370, 870]
        );
        assert!(debounced_trigger_times(&[], 350).is_empty());
    }

    #[test]
    fn own_exclusion_marker_blocks_background_echo_but_allows_manual_send() {
        assert!(!exclusion_allows_read(OWN_EXCLUSION_MARKER, false));
        assert!(exclusion_allows_read(OWN_EXCLUSION_MARKER, true));
        assert!(!exclusion_allows_read(b"OtherApp", true));
        assert!(!exclusion_allows_read(b"OtherApp", false));
    }

    #[test]
    fn canonical_image_hash_matches_readback_and_differs_between_images() {
        // 2x2 RGBA PNG 经过 canonical_png 再编码后哈希稳定；手机回写图片前
        // 预置的守卫哈希与剪贴板回读哈希必须一致，才能可靠抑制自回环。
        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 128, 250, 250, 250, 255,
        ];
        let source = encode_png(&rgba, 2, 2).unwrap();
        let canonical = canonical_png(&source).unwrap();
        let armed = ClipContent::Image {
            png: canonical.clone(),
            source: "png".into(),
        }
        .hash();
        let readback = ClipContent::Image {
            png: canonical,
            source: "image/png".into(),
        }
        .hash();
        assert_eq!(armed, readback);

        let other = encode_png(&[0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255], 2, 2)
            .unwrap();
        assert_ne!(
            armed,
            ClipContent::Image {
                png: other,
                source: "png".into(),
            }
            .hash()
        );
    }

    #[test]
    fn write_format_round_trips_rgba_through_v5_and_rgb_dib() {
        let rgba = vec![
            1, 2, 3, 4, 250, 200, 100, 128, 0, 0, 0, 0, 255, 255, 255, 255,
        ];
        let v5 = rgba_to_dib(&rgba, 2, 2, true).unwrap();
        assert_eq!(dib_to_rgba(&v5).unwrap().2, rgba);
        let rgb = rgba_to_dib(&rgba, 2, 2, false).unwrap();
        let decoded = dib_to_rgba(&rgb).unwrap().2;
        assert_eq!(decoded[3], 255, "BI_RGB round trip is opaque");
        assert_eq!(decoded[7], 255, "BI_RGB round trip is opaque");
        assert_eq!(&decoded[0..3], &rgba[0..3]);
        assert!(rgba_to_dib(&rgba[..4], 2, 2, true).is_none());
        assert!(rgba_to_dib(&rgba, 0, 2, true).is_none());
        // Encoder output follows the same dimension and pixel budgets.
        assert!(dib_output_pixels(16_385, 1).is_none());
        assert!(dib_output_pixels(4_000, 4_001).is_none());
        assert_eq!(dib_output_pixels(2, 2), Some(4));
    }
}
