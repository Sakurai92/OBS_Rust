//! Display / window capture through Windows.Graphics.Capture.
//! Port (by behaviour) of plugins/win-capture + libobs-winrt/winrt-capture.cpp.
//!
//! MEMORY: like libobs, frames are copied out of the WGC frame pool into one
//! texture owned by the source. The pool itself is created with 2 buffers
//! (libobs uses 2 as well); nothing is read back to the CPU.

use crate::d3d::{texture_size, Device};
use parking_lot::Mutex;
use std::sync::Arc;
use windows::core::{Interface, Result, HSTRING};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D11::{ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::System::WinRT::Direct3D11::IDirect3DDxgiInterfaceAccess;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Debug)]
pub struct MonitorInfo {
    pub handle: isize,
    /// e.g. `\\.\DISPLAY1`
    pub device: String,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
    /// desktop position of the monitor's top-left corner
    pub x: i32,
    pub y: i32,
}

pub fn monitors() -> Vec<MonitorInfo> {
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let list = &mut *(data.0 as *mut Vec<MonitorInfo>);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(h, &mut info as *mut _ as *mut _).as_bool() {
            let r = info.monitorInfo.rcMonitor;
            let name = String::from_utf16_lossy(&info.szDevice)
                .trim_end_matches('\0')
                .to_string();
            list.push(MonitorInfo {
                handle: h.0 as isize,
                device: name,
                width: r.right - r.left,
                height: r.bottom - r.top,
                primary: info.monitorInfo.dwFlags & 1 != 0,
                x: r.left,
                y: r.top,
            });
        }
        true.into()
    }
    let mut list: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(cb),
            LPARAM(&mut list as *mut _ as isize),
        );
    }
    list
}

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub class: String,
    pub exe: String,
}

impl WindowInfo {
    /// OBS' window_capture "window" setting format: `title:class:exe`
    /// (with ':' in each part escaped as "#3A").
    pub fn obs_id(&self) -> String {
        let e = |s: &str| s.replace('#', "#22").replace(':', "#3A");
        format!("{}:{}:{}", e(&self.title), e(&self.class), e(&self.exe))
    }
}

fn decode_obs_part(s: &str) -> String {
    s.replace("#3A", ":").replace("#22", "#")
}

pub fn windows() -> Vec<WindowInfo> {
    unsafe extern "system" fn cb(hwnd: HWND, data: LPARAM) -> BOOL {
        let list = &mut *(data.0 as *mut Vec<WindowInfo>);
        if !IsWindowVisible(hwnd).as_bool() {
            return true.into();
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 {
            return true.into();
        }
        let mut title = [0u16; 512];
        let n = GetWindowTextW(hwnd, &mut title);
        if n <= 0 {
            return true.into();
        }
        let mut class = [0u16; 256];
        let c = GetClassNameW(hwnd, &mut class);
        let exe = window_exe(hwnd).unwrap_or_default();
        list.push(WindowInfo {
            hwnd: hwnd.0 as isize,
            title: String::from_utf16_lossy(&title[..n as usize]),
            class: String::from_utf16_lossy(&class[..c.max(0) as usize]),
            exe,
        });
        true.into()
    }
    let mut list: Vec<WindowInfo> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

fn window_exe(hwnd: HWND) -> Option<String> {
    use windows::Win32::System::Threading::*;
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = windows::Win32::Foundation::CloseHandle(h);
        r.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        Some(path.rsplit('\\').next().unwrap_or(&path).to_string())
    }
}

/// Find the window matching an OBS `title:class:exe` id. Like OBS' default
/// priority (WINDOW_PRIORITY_EXE): same exe + class first, then title.
pub fn find_window(obs_id: &str) -> Option<WindowInfo> {
    let mut parts = obs_id.splitn(3, ':');
    let title = decode_obs_part(parts.next()?);
    let class = decode_obs_part(parts.next().unwrap_or(""));
    let exe = decode_obs_part(parts.next().unwrap_or(""));
    let list = windows();
    list.iter()
        .find(|w| w.title == title && w.class == class && w.exe.eq_ignore_ascii_case(&exe))
        .or_else(|| {
            list.iter()
                .find(|w| w.class == class && w.exe.eq_ignore_ascii_case(&exe))
        })
        .or_else(|| list.iter().find(|w| w.title == title))
        .cloned()
}

pub enum CaptureTarget {
    Monitor(isize),
    Window(isize),
    /// e.g. a composition visual (browser source)
    Item(GraphicsCaptureItem),
}

struct Latest {
    texture: Option<ID3D11Texture2D>,
    width: u32,
    height: u32,
    serial: u64,
}

/// A running WGC capture. The latest frame is kept in a GPU texture.
pub struct WgcCapture {
    _item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    latest: Arc<Mutex<Latest>>,
}

impl WgcCapture {
    pub fn start(dev: &Device, target: CaptureTarget, cursor: bool) -> Result<Self> {
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe {
            match target {
                CaptureTarget::Monitor(h) => interop.CreateForMonitor(HMONITOR(h as _))?,
                CaptureTarget::Window(h) => interop.CreateForWindow(HWND(h as _))?,
                CaptureTarget::Item(i) => i,
            }
        };
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &dev.winrt,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsCursorCaptureEnabled(cursor);
        // Windows 11: hide the yellow border (ignored when unsupported).
        let _ = session.SetIsBorderRequired(false);

        let latest = Arc::new(Mutex::new(Latest {
            texture: None,
            width: 0,
            height: 0,
            serial: 0,
        }));
        let l2 = latest.clone();
        // ID3D11Device is free-threaded and the immediate context has
        // multithread protection enabled in Device::new().
        struct SendDev(Device);
        unsafe impl Send for SendDev {}
        unsafe impl Sync for SendDev {}
        let d2 = SendDev(dev.clone());
        let last_size = Arc::new(Mutex::new(size));
        pool.FrameArrived(&TypedEventHandler::<
            Direct3D11CaptureFramePool,
            windows::core::IInspectable,
        >::new(move |pool, _| {
            let d2 = &d2; // capture the whole Send wrapper, not its fields
            let Some(pool) = pool.as_ref() else {
                return Ok(());
            };
            let frame = pool.TryGetNextFrame()?;
            let content = frame.ContentSize()?;
            {
                let mut ls = last_size.lock();
                if content.Width != ls.Width || content.Height != ls.Height {
                    *ls = content;
                    pool.Recreate(
                        &d2.0.winrt,
                        DirectXPixelFormat::B8G8R8A8UIntNormalized,
                        2,
                        content,
                    )?;
                }
            }
            let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
            let src: ID3D11Texture2D = unsafe { access.GetInterface()? };
            let (sw, sh, fmt) = texture_size(&src);
            let w = (content.Width.max(1) as u32).min(sw);
            let h = (content.Height.max(1) as u32).min(sh);
            let mut l = l2.lock();
            if l.texture.is_none() || l.width != w || l.height != h {
                l.texture = Some(d2.0.texture(w, h, fmt, D3D11_BIND_SHADER_RESOURCE)?);
                l.width = w;
                l.height = h;
            }
            let dst = l.texture.as_ref().unwrap();
            let bx = windows::Win32::Graphics::Direct3D11::D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: w,
                bottom: h,
                back: 1,
            };
            unsafe {
                d2.0.context
                    .CopySubresourceRegion(dst, 0, 0, 0, 0, &src, 0, Some(&bx))
            };
            l.serial += 1;
            if l.serial == 1 {
                log::info!("capture: first frame {w}x{h}");
            }
            Ok(())
        }))?;
        session.StartCapture()?;
        log::info!("capture: started ({}x{})", size.Width, size.Height);
        Ok(Self {
            _item: item,
            pool,
            session,
            latest,
        })
    }

    /// Latest captured frame (texture, width, height).
    pub fn frame(&self) -> Option<(ID3D11Texture2D, u32, u32)> {
        let l = self.latest.lock();
        l.texture.as_ref().map(|t| (t.clone(), l.width, l.height))
    }
}

impl Drop for WgcCapture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

/// Resolve an OBS `monitor_capture` source's settings to a monitor handle.
/// OBS stores `monitor_id` (device path) in newer versions and `monitor` (index) in older.
pub fn resolve_monitor(
    settings: &serde_json::Map<String, serde_json::Value>,
) -> Option<MonitorInfo> {
    let mons = monitors();
    if let Some(id) = settings.get("monitor_id").and_then(|v| v.as_str()) {
        if let Some(m) = mons
            .iter()
            .find(|m| id.contains(&m.device) || m.device == id)
        {
            return Some(m.clone());
        }
    }
    if let Some(i) = settings.get("monitor").and_then(|v| v.as_i64()) {
        if let Some(m) = mons.get(i as usize) {
            return Some(m.clone());
        }
    }
    mons.iter().find(|m| m.primary).or(mons.first()).cloned()
}

pub fn hstring(s: &str) -> HSTRING {
    HSTRING::from(s)
}
