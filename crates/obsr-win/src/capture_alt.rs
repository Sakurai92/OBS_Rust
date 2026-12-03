//! The other capture methods of OBS' win-capture plugin:
//! - DXGI desktop duplication for display capture (duplicator-monitor-capture)
//! - BitBlt / PrintWindow for window capture (window-capture "BitBlt")
//! They are used when the source's "method" setting asks for them, or as a
//! fallback when Windows Graphics Capture is not available.

use crate::compositor::AlphaMode;
use crate::d3d::Device;
use crate::sources::VideoInput;
use windows::core::{Interface, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::*;

/// DXGI output duplication of one monitor.
pub struct DxgiDuplication {
    dev: Device,
    dup: Option<IDXGIOutputDuplication>,
    output: IDXGIOutput1,
    tex: Option<(ID3D11Texture2D, u32, u32)>,
    cursor: bool,
    hmon: isize,
}

/// HDR-aware duplication like OBS (DuplicateOutput1 with FP16 first): on an
/// HDR monitor frames arrive as scRGB R16G16B16A16_FLOAT.
fn duplicate(output: &IDXGIOutput1, dev: &Device) -> Result<IDXGIOutputDuplication> {
    if let Ok(o5) = output.cast::<IDXGIOutput5>() {
        let fmts = [DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM];
        if let Ok(d) = unsafe { o5.DuplicateOutput1(&dev.device, 0, &fmts) } {
            return Ok(d);
        }
    }
    unsafe { output.DuplicateOutput(&dev.device) }
}

impl DxgiDuplication {
    pub fn start(dev: &Device, hmonitor: isize, cursor: bool) -> Result<Self> {
        let dxgi: IDXGIDevice = dev.device.cast()?;
        let adapter = unsafe { dxgi.GetAdapter()? };
        let mut i = 0;
        loop {
            let out = unsafe { adapter.EnumOutputs(i)? }; // errors when exhausted
            let desc = unsafe { out.GetDesc()? };
            if desc.Monitor.0 as isize == hmonitor {
                let output: IDXGIOutput1 = out.cast()?;
                let dup = duplicate(&output, dev)?;
                log::info!("capture: DXGI duplication of monitor {hmonitor:#x}");
                return Ok(Self {
                    dev: dev.clone(),
                    dup: Some(dup),
                    output,
                    tex: None,
                    cursor,
                    hmon: hmonitor,
                });
            }
            i += 1;
        }
    }
}

impl VideoInput for DxgiDuplication {
    fn frame(&mut self) -> Option<(ID3D11Texture2D, u32, u32, AlphaMode)> {
        if self.dup.is_none() {
            // access lost (mode change, UAC, fullscreen switch): reopen
            self.dup = duplicate(&self.output, &self.dev).ok();
        }
        if let Some(dup) = &self.dup {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match unsafe { dup.AcquireNextFrame(0, &mut info, &mut res) } {
                Ok(()) => {
                    if let Some(src) = res.and_then(|r| r.cast::<ID3D11Texture2D>().ok()) {
                        let (w, h, f) = crate::d3d::texture_size(&src);
                        let cur_f = self.tex.as_ref().map(|t| crate::d3d::texture_size(&t.0).2);
                        if self
                            .tex
                            .as_ref()
                            .map(|t| (t.1, t.2) != (w, h))
                            .unwrap_or(true)
                            || cur_f != Some(f)
                        {
                            self.tex = if f == DXGI_FORMAT_R16G16B16A16_FLOAT {
                                self.dev
                                    .texture(w, h, f, D3D11_BIND_SHADER_RESOURCE)
                                    .ok()
                                    .map(|t| (t, w, h))
                            } else {
                                gdi_texture(&self.dev, w, h).ok().map(|t| (t, w, h))
                            };
                        }
                        if let Some((t, _, _)) = &self.tex {
                            unsafe { self.dev.context.CopyResource(t, &src) };
                        }
                    }
                    unsafe {
                        let _ = dup.ReleaseFrame();
                    }
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                Err(_) => self.dup = None,
            }
        }
        if self.cursor {
            if let Some((t, w, h)) = self.tex.as_ref().filter(|t| {
                crate::d3d::texture_size(&t.0).2 == DXGI_FORMAT_B8G8R8A8_UNORM
            }) {
                draw_cursor_on(&self.dev, t, *w, *h, monitor_origin(self.hmon));
            }
        }
        self.tex
            .as_ref()
            .map(|(t, w, h)| (t.clone(), *w, *h, AlphaMode::Opaque))
    }
}

fn monitor_origin(hmon: isize) -> (i32, i32) {
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let _ = GetMonitorInfoW(HMONITOR(hmon as _), &mut mi);
    }
    (mi.rcMonitor.left, mi.rcMonitor.top)
}

/// A texture GDI can draw into (for the cursor), like OBS' duplicator copy.
fn gdi_texture(dev: &Device, w: u32, h: u32) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: D3D11_RESOURCE_MISC_GDI_COMPATIBLE.0 as u32,
    };
    let mut t = None;
    unsafe { dev.device.CreateTexture2D(&desc, None, Some(&mut t))? };
    Ok(t.unwrap())
}

/// Draw the mouse cursor (duplication frames do not contain it).
fn draw_cursor_on(_dev: &Device, tex: &ID3D11Texture2D, _w: u32, _h: u32, origin: (i32, i32)) {
    unsafe {
        let mut ci = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut ci).is_err() || ci.flags.0 & CURSOR_SHOWING.0 == 0 {
            return;
        }
        let Ok(surface) = tex.cast::<IDXGISurface1>() else {
            return;
        };
        let Ok(hdc) = surface.GetDC(false) else {
            return;
        };
        let mut ii = ICONINFO::default();
        if GetIconInfo(HICON(ci.hCursor.0), &mut ii).is_ok() {
            let _ = DrawIconEx(
                hdc,
                ci.ptScreenPos.x - origin.0 - ii.xHotspot as i32,
                ci.ptScreenPos.y - origin.1 - ii.yHotspot as i32,
                HICON(ci.hCursor.0),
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
        let _ = surface.ReleaseDC(None);
    }
}

/// BitBlt/PrintWindow window capture.
pub struct BitBltCapture {
    dev: Device,
    hwnd: HWND,
    cursor: bool,
    tex: Option<(ID3D11Texture2D, u32, u32)>,
    buf: Vec<u8>,
}

impl BitBltCapture {
    pub fn start(dev: &Device, hwnd: isize, cursor: bool) -> Self {
        log::info!("capture: BitBlt window {hwnd:#x}");
        Self {
            dev: dev.clone(),
            hwnd: HWND(hwnd as _),
            cursor,
            tex: None,
            buf: Vec::new(),
        }
    }

    fn grab(&mut self) -> Option<(u32, u32)> {
        unsafe {
            if !IsWindow(self.hwnd).as_bool() || IsIconic(self.hwnd).as_bool() {
                return None;
            }
            let mut rc = RECT::default();
            GetClientRect(self.hwnd, &mut rc).ok()?;
            let (w, h) = ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1));
            let wdc = GetDC(self.hwnd);
            let mdc = CreateCompatibleDC(wdc);
            let bmp = CreateCompatibleBitmap(wdc, w, h);
            let old = SelectObject(mdc, bmp);
            // PrintWindow with PW_RENDERFULLCONTENT also works for hardware
            // accelerated windows (browsers); fall back to a plain BitBlt
            let ok = PrintWindow(self.hwnd, mdc, PRINT_WINDOW_FLAGS(1 | 2)).as_bool()
                || BitBlt(mdc, 0, 0, w, h, wdc, 0, 0, SRCCOPY).is_ok();
            if ok && self.cursor {
                let mut ci = CURSORINFO {
                    cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                    ..Default::default()
                };
                if GetCursorInfo(&mut ci).is_ok() && ci.flags.0 & CURSOR_SHOWING.0 != 0 {
                    let mut pt = ci.ptScreenPos;
                    let _ = ScreenToClient(self.hwnd, &mut pt);
                    let mut ii = ICONINFO::default();
                    if GetIconInfo(HICON(ci.hCursor.0), &mut ii).is_ok() {
                        let _ = DrawIconEx(
                            mdc,
                            pt.x - ii.xHotspot as i32,
                            pt.y - ii.yHotspot as i32,
                            HICON(ci.hCursor.0),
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
                }
            }
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            self.buf.resize((w * h * 4) as usize, 0);
            let lines = GetDIBits(
                mdc,
                bmp,
                0,
                h as u32,
                Some(self.buf.as_mut_ptr() as _),
                &mut bi,
                DIB_RGB_COLORS,
            );
            SelectObject(mdc, old);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(mdc);
            ReleaseDC(self.hwnd, wdc);
            (ok && lines > 0).then_some((w as u32, h as u32))
        }
    }
}

impl VideoInput for BitBltCapture {
    fn frame(&mut self) -> Option<(ID3D11Texture2D, u32, u32, AlphaMode)> {
        if let Some((w, h)) = self.grab() {
            if self
                .tex
                .as_ref()
                .map(|t| (t.1, t.2) != (w, h))
                .unwrap_or(true)
            {
                self.tex = self
                    .dev
                    .texture(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE)
                    .ok()
                    .map(|t| (t, w, h));
            }
            if let Some((t, w, _)) = &self.tex {
                unsafe {
                    self.dev
                        .context
                        .UpdateSubresource(t, 0, None, self.buf.as_ptr() as _, w * 4, 0)
                };
            }
        }
        self.tex
            .as_ref()
            .map(|(t, w, h)| (t.clone(), *w, *h, AlphaMode::Opaque))
    }
}
