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
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{BI_BITFIELDS, BI_RGB};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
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

/// Starts the hidden listener window (worker thread) and the async pump.
pub fn start(app: AppHandle) -> Result<(), String> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let _ = WAKE.set(tx);

    std::thread::Builder::new()
        .name("airloom-clipboard".to_string())
        .spawn(listener_thread)
        .map_err(|err| format!("clipboard listener spawn failed: {err}"))?;

    tauri::async_runtime::spawn(async move {
        while rx.recv().await.is_some() {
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

/// Reads the current clipboard. Returns None for excluded or unsupported data.
pub fn read_local() -> Option<ClipContent> {
    unsafe {
        OpenClipboard(None).ok()?;
        let result = read_locked();
        let _ = CloseClipboard();
        result
    }
}

unsafe fn read_locked() -> Option<ClipContent> {
    if GetClipboardData(exclusion_format()).is_ok() {
        return None;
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
        if let Some(raw) = global_bytes(handle) {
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
    let hglobal = HGLOBAL(handle.0);
    let pointer = GlobalLock(hglobal);
    if pointer.is_null() {
        return None;
    }
    let size = GlobalSize(hglobal);
    let bytes = if size == 0 {
        None
    } else {
        Some(std::slice::from_raw_parts(pointer as *const u8, size).to_vec())
    };
    let _ = GlobalUnlock(hglobal);
    bytes
}

// -- writing ---------------------------------------------------------------

/// Applies remote text to the local clipboard.
pub fn write_text(text: &str) -> Result<(), String> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let bytes: Vec<u8> = wide.iter().flat_map(|unit| unit.to_le_bytes()).collect();
    unsafe {
        OpenClipboard(None).map_err(|err| err.to_string())?;
        let result = (|| -> Result<(), String> {
            EmptyClipboard().map_err(|err| err.to_string())?;
            let handle = global_from_bytes(&bytes).ok_or("clipboard allocation failed")?;
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(handle))
                .map_err(|err| err.to_string())?;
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
    let dib = rgba_to_dib(rgba.as_raw(), width, height, false);
    let dibv5 = rgba_to_dib(rgba.as_raw(), width, height, true);
    unsafe {
        OpenClipboard(None).map_err(|err| err.to_string())?;
        let result = (|| -> Result<(), String> {
            EmptyClipboard().map_err(|err| err.to_string())?;
            let png_handle = global_from_bytes(&png).ok_or("clipboard allocation failed")?;
            SetClipboardData(png_format(), Some(png_handle)).map_err(|err| err.to_string())?;
            let dib_handle = global_from_bytes(&dib).ok_or("clipboard allocation failed")?;
            SetClipboardData(CF_DIB.0 as u32, Some(dib_handle)).map_err(|err| err.to_string())?;
            let v5_handle = global_from_bytes(&dibv5).ok_or("clipboard allocation failed")?;
            SetClipboardData(CF_DIBV5.0 as u32, Some(v5_handle))
                .map_err(|err| err.to_string())?;
            Ok(())
        })();
        let _ = CloseClipboard();
        result?;
        Ok(png)
    }
}

unsafe fn global_from_bytes(bytes: &[u8]) -> Option<HANDLE> {
    let hglobal = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).ok()?;
    let pointer = GlobalLock(hglobal);
    if pointer.is_null() {
        let _ = windows::Win32::Foundation::GlobalFree(Some(hglobal));
        return None;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer as *mut u8, bytes.len());
    let _ = GlobalUnlock(hglobal);
    Some(HANDLE(hglobal.0))
}

// -- image helpers ---------------------------------------------------------

pub fn encode_png(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(out)
}

fn read_u16(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn read_u32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

/// Decodes a packed DIB (BITMAPINFOHEADER, optionally BITMAPV5HEADER) to RGBA.
fn dib_to_rgba(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if data.len() < 40 {
        return None;
    }
    let header_size = read_u32(data, 0) as usize;
    let width = read_u32(data, 4) as i32;
    let height = read_u32(data, 8) as i32;
    let bit_count = read_u16(data, 14);
    let compression = read_u32(data, 16);
    let clr_used = read_u32(data, 32) as usize;
    if width <= 0 || height == 0 {
        return None;
    }
    let width = width as u32;
    let top_down = height < 0;
    let height = height.unsigned_abs();
    let mut offset = header_size;
    let mut r_mask = 0x00FF_0000u32;
    let mut g_mask = 0x0000_FF00u32;
    let mut b_mask = 0x0000_00FFu32;
    let mut a_mask = 0xFF00_0000u32;
    if compression == BI_BITFIELDS.0 || header_size >= 108 {
        if data.len() < header_size + 12 {
            return None;
        }
        r_mask = read_u32(data, 40);
        g_mask = read_u32(data, 44);
        b_mask = read_u32(data, 48);
        if header_size >= 56 {
            a_mask = read_u32(data, 52);
        }
        if header_size == 40 {
            offset += 12;
        }
    }
    let palette_len = match bit_count {
        1 | 4 | 8 => {
            if clr_used == 0 {
                1usize << bit_count
            } else {
                clr_used
            }
        }
        16 | 24 | 32 => 0,
        _ => return None,
    };
    let palette_at = offset;
    offset += palette_len * 4;
    if compression != BI_RGB.0 && compression != BI_BITFIELDS.0 && compression != 3 {
        // BI_JPEG/BI_PNG or unknown: not safe to parse here.
        if bit_count >= 16 {
            return None;
        }
    }
    let stride = ((width as usize * bit_count as usize + 31) / 32) * 4;
    let needed = offset + stride * height as usize;
    if data.len() < needed {
        return None;
    }
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for row in 0..height as usize {
        let src_row = if top_down { row } else { height as usize - 1 - row };
        let row_start = offset + src_row * stride;
        for column in 0..width as usize {
            let bit_index = column * bit_count as usize;
            let pixel = &data[row_start + bit_index / 8..];
            let (r, g, b, a) = match bit_count {
                32 => {
                    let value = u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
                    let a = if a_mask != 0 { (value & a_mask) >> 24 } else { 255 };
                    if r_mask != 0 {
                        (
                            (value & r_mask) >> 16,
                            (value & g_mask) >> 8,
                            value & b_mask,
                            if a == 0 { 255 } else { a },
                        )
                    } else {
                        (
                            (value >> 16) & 0xff,
                            (value >> 8) & 0xff,
                            value & 0xff,
                            if a == 0 { 255 } else { a },
                        )
                    }
                }
                24 => (pixel[2] as u32, pixel[1] as u32, pixel[0] as u32, 255),
                16 => {
                    let value = u16::from_le_bytes([pixel[0], pixel[1]]) as u32;
                    let r = ((value >> 10) & 0x1f) * 255 / 31;
                    let g = ((value >> 5) & 0x1f) * 255 / 31;
                    let b = (value & 0x1f) * 255 / 31;
                    (r, g, b, 255)
                }
                8 | 4 | 1 => {
                    let index = match bit_count {
                        8 => pixel[0] as usize,
                        4 => ((pixel[0] >> (if bit_index % 8 == 0 { 4 } else { 0 })) & 0x0f) as usize,
                        _ => ((pixel[0] >> (7 - bit_index % 8)) & 1) as usize,
                    };
                    if palette_len == 0 || index >= palette_len {
                        return None;
                    }
                    let at = palette_at + index * 4;
                    (data[at + 2] as u32, data[at + 1] as u32, data[at] as u32, 255)
                }
                _ => return None,
            };
            let at = (row * width as usize + column) * 4;
            rgba[at] = r as u8;
            rgba[at + 1] = g as u8;
            rgba[at + 2] = b as u8;
            rgba[at + 3] = a as u8;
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

fn rgba_to_dib(rgba: &[u8], width: u32, height: u32, v5: bool) -> Vec<u8> {
    let header = if v5 { 124usize } else { 40usize };
    let stride = width as usize * 4;
    let mut out = vec![0u8; header + stride * height as usize];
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
    write_u32(&mut out, 20, (stride * height as usize) as u32);
    write_u32(&mut out, 24, 2835);
    write_u32(&mut out, 28, 2835);
    if v5 {
        write_u32(&mut out, 40, 0x00FF_0000);
        write_u32(&mut out, 44, 0x0000_FF00);
        write_u32(&mut out, 48, 0x0000_00FF);
        write_u32(&mut out, 52, 0xFF00_0000);
        write_u32(&mut out, 56, 0x7352_4742); // LCS_sRGB
    }
    for row in 0..height as usize {
        let src_row = height as usize - 1 - row;
        for column in 0..width as usize {
            let src = (src_row * width as usize + column) * 4;
            let dst = header + row * stride + column * 4;
            out[dst] = rgba[src + 2];
            out[dst + 1] = rgba[src + 1];
            out[dst + 2] = rgba[src];
            out[dst + 3] = rgba[src + 3];
        }
    }
    out
}
