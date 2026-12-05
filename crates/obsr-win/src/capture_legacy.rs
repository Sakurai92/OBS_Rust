//! The two older win-capture methods OBS still offers:
//! - Display capture "DXGI Desktop Duplication" (duplicator-monitor-capture.c,
//!   libobs-d3d11 d3d11-duplicator.cpp)
//! - Window capture "BitBlt" (window-capture.c, dc-capture.c)
//!
//! Both are polled from the graphics thread like OBS' video_tick.
//! MEMORY: one texture per source (+ one DIB for BitBlt), reused across frames.

use crate::d3d::{texture_size, Device};
use parking_lot::Mutex;
use windows::core::{Interface, Result};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D11::{ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8X8_UNORM,
};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

// ------------------------------------------------------------------ DXGI

pub struct DxgiCapture {
    monitor: isize,
    inner: Mutex<DxgiInner>,
}

struct DxgiInner {
    dup: Option<IDXGIOutputDuplication>,
    tex: Option<ID3D11Texture2D>,
    size: (u32, u32),
    retry_at: std::time::Instant,
}

fn duplicate(dev: &Device, monitor: isize) -> Result<IDXGIOutputDuplication> {
    let dxgi: IDXGIDevice = dev.device.cast()?;
    let adapter = unsafe { dxgi.GetAdapter()? };
    let mut i = 0;
    loop {
        let out = unsafe { adapter.EnumOutputs(i)? };
        let desc = unsafe { out.GetDesc()? };
        if desc.Monitor.0 as isize == monitor {
            let o1: IDXGIOutput1 = out.cast()?;
            return unsafe { o1.DuplicateOutput(&dev.device) };
        }
        i += 1;
    }
}

impl DxgiCapture {
    pub fn start(dev: &Device, monitor: isize) -> Result<Self> {
        let dup = duplicate(dev, monitor)?;
        Ok(Self {
            monitor,
            inner: Mutex::new(DxgiInner {
                dup: Some(dup),
                tex: None,
                size: (0, 0),
                retry_at: std::time::Instant::now(),
            }),
        })
    }

    /// Grab a new frame if one is ready and return the latest texture.
    pub fn frame(&self, dev: &Device) -> Option<(ID3D11Texture2D, u32, u32)> {
        let mut g = self.inner.lock();
        if g.dup.is_none() && std::time::Instant::now() >= g.retry_at {
            // access lost (mode change, UAC desktop): re-create like OBS
            g.dup = duplicate(dev, self.monitor).ok();
            g.retry_at = std::time::Instant::now() + std::time::Duration::from_secs(1);
        }
        if let Some(dup) = g.dup.clone() {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match unsafe { dup.AcquireNextFrame(0, &mut info, &mut res) } {
                Ok(()) => {
                    if let Some(t) = res.and_then(|r| r.cast::<ID3D11Texture2D>().ok()) {
                        let (w, h, _) = texture_size(&t);
                        if g.size != (w, h) || g.tex.is_none() {
                            g.tex = dev
                                .texture(
                                    w,
                                    h,
                                    DXGI_FORMAT_B8G8R8A8_UNORM,
                                    D3D11_BIND_SHADER_RESOURCE,
                                )
                                .ok();
                            g.size = (w, h);
                        }
                        if let Some(dst) = &g.tex {
                            unsafe { dev.context.CopyResource(dst, &t) };
                        }
                    }
                    let _ = unsafe { dup.ReleaseFrame() };
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                Err(_) => {
                    g.dup = None;
                    g.retry_at = std::time::Instant::now() + std::time::Duration::from_secs(1);
                }
            }
        }
        g.tex.clone().map(|t| (t, g.size.0, g.size.1))
    }
}

// ------------------------------------------------------------------ BitBlt

pub struct GdiCapture {
    hwnd: isize,
    cursor: bool,
    /// client area only (OBS window capture default)
    client: bool,
    inner: Mutex<GdiInner>,
}

struct GdiInner {
    memdc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    size: (u32, u32),
    tex: Option<ID3D11Texture2D>,
    /// frame() is called more than once per tick; grab once
    last: Option<std::time::Instant>,
}

// The GDI handles are only used from the graphics thread.
unsafe impl Send for GdiInner {}

impl GdiInner {
    fn free(&mut self) {
        unsafe {
            if !self.memdc.is_invalid() {
                SelectObject(self.memdc, self.old);
                let _ = DeleteObject(self.bmp);
                let _ = DeleteDC(self.memdc);
            }
        }
        self.memdc = HDC::default();
        self.bits = std::ptr::null_mut();
    }
}

impl Drop for GdiCapture {
    fn drop(&mut self) {
        self.inner.lock().free();
    }
}

impl GdiCapture {
    pub fn start(hwnd: isize, cursor: bool, client: bool) -> Self {
        Self {
            hwnd,
            cursor,
            client,
            inner: Mutex::new(GdiInner {
                memdc: HDC::default(),
                bmp: HBITMAP::default(),
                old: HGDIOBJ::default(),
                bits: std::ptr::null_mut(),
                size: (0, 0),
                tex: None,
                last: None,
            }),
        }
    }

    pub fn frame(&self, dev: &Device) -> Option<(ID3D11Texture2D, u32, u32)> {
        let hwnd = HWND(self.hwnd as _);
        let mut g = self.inner.lock();
        if g.last
            .map(|t| t.elapsed() < std::time::Duration::from_millis(8))
            .unwrap_or(false)
        {
            return g.tex.clone().map(|t| (t, g.size.0, g.size.1));
        }
        g.last = Some(std::time::Instant::now());
        unsafe {
            if !IsWindow(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return g.tex.clone().map(|t| (t, g.size.0, g.size.1));
            }
            let mut r = RECT::default();
            if self.client {
                GetClientRect(hwnd, &mut r).ok()?;
            } else {
                GetWindowRect(hwnd, &mut r).ok()?;
                r = RECT {
                    left: 0,
                    top: 0,
                    right: r.right - r.left,
                    bottom: r.bottom - r.top,
                };
            }
            let (w, h) = (
                (r.right - r.left).max(1) as u32,
                (r.bottom - r.top).max(1) as u32,
            );
            let wdc = if self.client {
                GetDC(hwnd)
            } else {
                GetWindowDC(hwnd)
            };
            if wdc.is_invalid() {
                return None;
            }
            if g.size != (w, h) || g.memdc.is_invalid() {
                g.free();
                let memdc = CreateCompatibleDC(wdc);
                let bi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w as i32,
                        biHeight: -(h as i32), // top-down
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits = std::ptr::null_mut();
                let Ok(bmp) = CreateDIBSection(memdc, &bi, DIB_RGB_COLORS, &mut bits, None, 0)
                else {
                    let _ = DeleteDC(memdc);
                    ReleaseDC(hwnd, wdc);
                    return None;
                };
                g.old = SelectObject(memdc, bmp);
                g.memdc = memdc;
                g.bmp = bmp;
                g.bits = bits as *mut u8;
                g.size = (w, h);
                // X8: BitBlt leaves alpha at 0, sample it as opaque
                g.tex = dev
                    .texture(w, h, DXGI_FORMAT_B8G8R8X8_UNORM, D3D11_BIND_SHADER_RESOURCE)
                    .ok();
            }
            let _ = BitBlt(g.memdc, 0, 0, w as i32, h as i32, wdc, 0, 0, SRCCOPY);
            ReleaseDC(hwnd, wdc);
            if self.cursor {
                draw_cursor(g.memdc, hwnd, self.client);
            }
            let _ = GdiFlush();
            if let (Some(t), false) = (&g.tex, g.bits.is_null()) {
                dev.context
                    .UpdateSubresource(t, 0, None, g.bits as *const _, w * 4, 0);
            }
        }
        g.tex.clone().map(|t| (t, g.size.0, g.size.1))
    }
}

/// dc-capture.c draw_cursor
unsafe fn draw_cursor(dc: HDC, hwnd: HWND, client: bool) {
    let mut ci = CURSORINFO {
        cbSize: std::mem::size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    if GetCursorInfo(&mut ci).is_err() || ci.flags.0 & CURSOR_SHOWING.0 == 0 {
        return;
    }
    let icon = HICON(ci.hCursor.0);
    let mut ii = ICONINFO::default();
    if GetIconInfo(icon, &mut ii).is_err() {
        return;
    }
    let mut p = ci.ptScreenPos;
    if client {
        let _ = ScreenToClient(hwnd, &mut p);
    } else {
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        p = POINT {
            x: p.x - r.left,
            y: p.y - r.top,
        };
    }
    let _ = DrawIconEx(
        dc,
        p.x - ii.xHotspot as i32,
        p.y - ii.yHotspot as i32,
        icon,
        0,
        0,
        0,
        None,
        DI_NORMAL,
    );
    if !ii.hbmColor.is_invalid() {
        let _ = DeleteObject(ii.hbmColor);
    }
    if !ii.hbmMask.is_invalid() {
        let _ = DeleteObject(ii.hbmMask);
    }
}

// ------------------------------------------------------------------ any

/// A capture of any method.
pub enum AnyCapture {
    Wgc(crate::capture::WgcCapture),
    Dxgi(DxgiCapture),
    Gdi(GdiCapture),
    Game(crate::game_capture::GameCapture),
}

impl AnyCapture {
    pub fn frame(&self, dev: &Device) -> Option<(ID3D11Texture2D, u32, u32)> {
        match self {
            AnyCapture::Wgc(c) => c.frame(),
            AnyCapture::Dxgi(c) => c.frame(dev),
            AnyCapture::Gdi(c) => c.frame(dev),
            AnyCapture::Game(c) => c.frame(dev),
        }
    }
}
