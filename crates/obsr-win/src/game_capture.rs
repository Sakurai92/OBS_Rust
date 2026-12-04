//! Game capture (win-capture/game-capture.c, inject-helper) for 64-bit
//! D3D11 / OpenGL / D3D9 games: injects obsr_hook.dll with
//! CreateRemoteThread(LoadLibraryW), then reads the shared texture (D3D11)
//! or the shared-memory frames (OpenGL, D3D9) the hook publishes. Until the hook delivers
//! frames (other APIs, 32-bit games, blocked injection) it falls back to
//! window capture of the same window, like the previous behaviour.

use crate::capture::{CaptureTarget, WgcCapture};
use crate::d3d::Device;
use obsr_hook::{
    data_mapping_name, mapping_name, texture_name, HookInfo, HOOK_MAGIC, KIND_SHMEM,
    KIND_SHTEX_NAMED,
};
use parking_lot::Mutex;
use std::path::PathBuf;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

pub fn hook_dll_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("obsr_hook.dll")))
        .unwrap_or_else(|| PathBuf::from("obsr_hook.dll"))
}

/// Whether `pid` is a 32-bit (WOW64) process.
pub fn is_wow64(pid: u32) -> bool {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut wow = BOOL(0);
        let _ = IsWow64Process(p, &mut wow);
        let _ = CloseHandle(p);
        wow.as_bool()
    }
}

/// Directory holding the 32-bit helper + DLL (next to the exe, or
/// OBSR_HOOK32_DIR).
fn hook32_dir() -> PathBuf {
    std::env::var_os("OBSR_HOOK32_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()?
                .parent()
                .map(|d| d.to_path_buf())
        })
        .unwrap_or_default()
}

/// Load the hook into process `pid` (inject-helper.c). 32-bit targets go
/// through obsr_inject32.exe with obsr_hook32.dll, as OBS uses
/// inject-helper32.exe / graphics-hook32.dll.
pub fn inject(pid: u32, dll: &std::path::Path) -> Result<(), String> {
    if !is_wow64(pid) {
        return obsr_hook::inject::inject_library(pid, dll);
    }
    let dir = hook32_dir();
    let helper = dir.join("obsr_inject32.exe");
    let dll32 = dir.join("obsr_hook32.dll");
    if !helper.exists() || !dll32.exists() {
        return Err("32-bit hook (obsr_inject32.exe / obsr_hook32.dll) not found".into());
    }
    let mut cmd = std::process::Command::new(&helper);
    cmd.arg(pid.to_string()).arg(&dll32);
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("{}: {e}", helper.display()))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "inject32: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

struct Shm {
    map: HANDLE,
    view: *mut HookInfo,
}
unsafe impl Send for Shm {}

impl Drop for Shm {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view as _,
            });
            let _ = CloseHandle(self.map);
        }
    }
}

fn open_shm(pid: u32) -> Option<Shm> {
    let name: Vec<u16> = mapping_name(pid).encode_utf16().chain([0]).collect();
    unsafe {
        let map = OpenFileMappingW(FILE_MAP_ALL_ACCESS.0, false, PCWSTR(name.as_ptr())).ok()?;
        let view = MapViewOfFile(
            map,
            FILE_MAP_ALL_ACCESS,
            0,
            0,
            std::mem::size_of::<HookInfo>(),
        )
        .Value as *mut HookInfo;
        if view.is_null() {
            let _ = CloseHandle(map);
            return None;
        }
        Some(Shm { map, view })
    }
}

/// Pixel mapping of a shmem hook (serial, mapping, view)
struct DataMap {
    serial: u32,
    map: HANDLE,
    view: *const u8,
}
unsafe impl Send for DataMap {}
impl Drop for DataMap {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view as _,
            });
            let _ = CloseHandle(self.map);
        }
    }
}

fn open_data(pid: u32, serial: u32) -> Option<DataMap> {
    let name: Vec<u16> = data_mapping_name(pid, serial)
        .encode_utf16()
        .chain([0])
        .collect();
    unsafe {
        let map = OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR(name.as_ptr())).ok()?;
        let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0).Value as *const u8;
        if view.is_null() {
            let _ = CloseHandle(map);
            return None;
        }
        Some(DataMap { serial, map, view })
    }
}

struct Inner {
    data: Option<DataMap>,
    pid: u32,
    hwnd: isize,
    next_scan: std::time::Instant,
    shm: Option<Shm>,
    tex: Option<(u64, ID3D11Texture2D, u32, u32)>,
    last_frame: u64,
    last_new_frame: std::time::Instant,
    injected: bool,
    retry_at: std::time::Instant,
    fallback: Option<WgcCapture>,
}

/// game_capture options beyond the target (OBS properties).
#[derive(Clone, Copy, Debug, Default)]
pub struct GameOptions {
    /// limit_framerate: minimum µs between hooked frames (0 = off)
    pub min_interval_us: u32,
    /// hook_rate 0 slow / 1 normal / 2 fast / 3 fastest
    pub hook_rate: u8,
}

pub struct GameCapture {
    /// "any fullscreen application" mode: follow the foreground fullscreen window
    any: bool,
    cursor: bool,
    opts: GameOptions,
    inner: Mutex<Inner>,
}

fn tick() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
}

impl GameCapture {
    /// `hwnd` 0 = any fullscreen application.
    pub fn start(hwnd: isize, cursor: bool, opts: GameOptions) -> Self {
        let pid = window_pid(hwnd);
        Self {
            any: hwnd == 0,
            cursor,
            opts,
            inner: Mutex::new(Inner {
                data: None,
                pid,
                hwnd,
                next_scan: std::time::Instant::now(),
                shm: None,
                tex: None,
                last_frame: 0,
                last_new_frame: std::time::Instant::now(),
                injected: false,
                retry_at: std::time::Instant::now(),
                fallback: None,
            }),
        }
    }

    /// Hook frames, else window capture.
    pub fn frame(&self, dev: &Device) -> Option<(ID3D11Texture2D, u32, u32)> {
        let mut g = self.inner.lock();
        let now = std::time::Instant::now();
        if self.any && now >= g.next_scan {
            g.next_scan = now + std::time::Duration::from_secs(1);
            let fg = foreground_fullscreen();
            if fg != g.hwnd {
                // new target: start over (OBS: game-capture "any fullscreen" re-hook)
                g.hwnd = fg;
                g.pid = window_pid(fg);
                g.shm = None;
                g.tex = None;
                g.fallback = None;
                g.injected = false;
                g.retry_at = now;
            }
        }
        if g.hwnd == 0 {
            return None;
        }
        if g.shm.is_none() && now >= g.retry_at {
            g.retry_at = now
                + std::time::Duration::from_millis(match self.opts.hook_rate {
                    0 => 4000,
                    2 => 1000,
                    3 => 250,
                    _ => 2000,
                });
            g.shm = open_shm(g.pid);
            if g.shm.is_none() && !g.injected && g.pid != 0 && g.pid != std::process::id() {
                g.injected = true; // one attempt, like OBS' inject-helper per hook
                match inject(g.pid, &hook_dll_path()) {
                    Ok(()) => log::info!("game capture: hooked pid {}", g.pid),
                    Err(e) => log::warn!("game capture: injection into pid {} failed: {e}", g.pid),
                }
            }
        }
        let mut hooked = None;
        if let Some(shm) = &g.shm {
            let info = unsafe { &mut *shm.view };
            unsafe {
                std::ptr::write_volatile(&mut info.keepalive, tick());
                std::ptr::write_volatile(&mut info.min_interval_us, self.opts.min_interval_us);
            }
            let snap = unsafe { std::ptr::read_volatile(info) };
            if snap.magic == HOOK_MAGIC && snap.kind == KIND_SHTEX_NAMED && snap.serial != 0 {
                hooked = Some(snap);
            } else if snap.magic == HOOK_MAGIC && snap.handle != 0 {
                hooked = Some(snap);
            } else if snap.magic == HOOK_MAGIC && snap.kind == KIND_SHMEM && snap.width > 0 {
                return self.shmem_frame(&mut g, dev, snap, now);
            }
        }
        if let Some(info) = hooked {
            // D3D12 textures are keyed by serial (opened by name)
            let id = if info.kind == KIND_SHTEX_NAMED {
                (1u64 << 63) | info.serial as u64
            } else {
                info.handle
            };
            if g.tex.as_ref().map(|t| t.0) != Some(id) {
                let t = if info.kind == KIND_SHTEX_NAMED {
                    open_named(dev, &texture_name(g.pid, info.serial))
                } else {
                    open_shared(dev, info.handle)
                };
                g.tex = t.map(|t| (id, t, info.width, info.height));
            }
            if info.frame != g.last_frame {
                g.last_frame = info.frame;
                g.last_new_frame = now;
            }
            // hook alive and presenting: use it
            if g.last_new_frame.elapsed() < std::time::Duration::from_secs(3) {
                if let Some((_, t, w, h)) = g.tex.clone() {
                    g.fallback = None; // MEMORY: no WGC session while hooked
                    return Some((t, w, h));
                }
            }
        }
        if g.fallback.is_none() {
            g.fallback = WgcCapture::start(dev, CaptureTarget::Window(g.hwnd), self.cursor).ok();
        }
        g.fallback.as_ref().and_then(|f| f.frame())
    }

    /// OpenGL / D3D9 hooks: copy the published pixels into a texture.
    fn shmem_frame(
        &self,
        g: &mut Inner,
        dev: &Device,
        info: HookInfo,
        now: std::time::Instant,
    ) -> Option<(ID3D11Texture2D, u32, u32)> {
        if g.data
            .as_ref()
            .map(|d| d.serial != info.serial)
            .unwrap_or(true)
        {
            g.data = open_data(g.pid, info.serial);
            g.tex = None;
        }
        let key = info.serial as u64 | 1 << 63;
        if g.tex
            .as_ref()
            .map(|t| t.0 != key || t.2 != info.width || t.3 != info.height)
            .unwrap_or(true)
        {
            g.tex = dev
                .texture(
                    info.width,
                    info.height,
                    windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                    D3D11_BIND_SHADER_RESOURCE,
                )
                .ok()
                .map(|t| (key, t, info.width, info.height));
            g.last_frame = 0;
        }
        if info.frame != g.last_frame {
            if let (Some(d), Some((_, t, _, _))) = (&g.data, &g.tex) {
                unsafe {
                    dev.context
                        .UpdateSubresource(t, 0, None, d.view as _, info.pitch, 0);
                }
            }
            g.last_frame = info.frame;
            g.last_new_frame = now;
        }
        if g.last_new_frame.elapsed() < std::time::Duration::from_secs(3) {
            if let Some((_, t, w, h)) = g.tex.clone() {
                g.fallback = None;
                return Some((t, w, h));
            }
        }
        if g.fallback.is_none() {
            g.fallback = WgcCapture::start(dev, CaptureTarget::Window(g.hwnd), self.cursor).ok();
        }
        g.fallback.as_ref().and_then(|f| f.frame())
    }

    /// True while frames come from the hook.
    pub fn is_hooked(&self) -> bool {
        self.inner.lock().fallback.is_none()
    }
}

fn window_pid(hwnd: isize) -> u32 {
    if hwnd == 0 {
        return 0;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(HWND(hwnd as _), Some(&mut pid)) };
    pid
}

/// Foreground window that covers its whole monitor (game-capture.c
/// "any fullscreen application"), or 0.
pub fn foreground_fullscreen() -> isize {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowRect,
    };
    unsafe {
        let h = GetForegroundWindow();
        if h.0.is_null() || h == GetShellWindow() || h == GetDesktopWindow() {
            return 0;
        }
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() {
            return 0;
        }
        let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return 0;
        }
        let m = mi.rcMonitor;
        if r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom {
            // our own windows (fullscreen projector) are not games
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == std::process::id() {
                return 0;
            }
            h.0 as isize
        } else {
            0
        }
    }
}

/// Open a D3D12 hook texture by its name (ID3D11Device1::OpenSharedResourceByName).
pub fn open_named(dev: &Device, name: &str) -> Option<ID3D11Texture2D> {
    open_named_r(dev, name)
        .map_err(|e| log::warn!("open {name}: {e}"))
        .ok()
}

pub fn open_named_r(dev: &Device, name: &str) -> windows::core::Result<ID3D11Texture2D> {
    let w: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let d1: ID3D11Device1 = dev.device.cast()?;
    unsafe {
        d1.OpenSharedResourceByName::<_, ID3D11Texture2D>(
            windows::core::PCWSTR(w.as_ptr()),
            (windows::Win32::Graphics::Dxgi::DXGI_SHARED_RESOURCE_READ
                | windows::Win32::Graphics::Dxgi::DXGI_SHARED_RESOURCE_WRITE)
                .0,
        )
    }
}

/// Make the hook's texture usable here (tests / same-process hook).
pub fn open_shared(dev: &Device, handle: u64) -> Option<ID3D11Texture2D> {
    let mut t: Option<ID3D11Texture2D> = None;
    unsafe {
        dev.device
            .OpenSharedResource(HANDLE(handle as _), &mut t)
            .ok()?
    };
    t.and_then(|t| t.cast().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Child-process half of `injects_and_reads_frames`: present red frames.
    #[test]
    #[ignore]
    fn present_red_child() {
        use windows::Win32::Graphics::Direct3D::*;
        use windows::Win32::Graphics::Dxgi::Common::*;
        use windows::Win32::Graphics::Dxgi::*;
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::w!("STATIC"),
                windows::core::w!("obsr present test"),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                64,
                48,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let desc = DXGI_SWAP_CHAIN_DESC {
                BufferDesc: DXGI_MODE_DESC {
                    Width: 64,
                    Height: 48,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    ..Default::default()
                },
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                OutputWindow: hwnd,
                Windowed: TRUE,
                SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
                ..Default::default()
            };
            let (mut sc, mut dev, mut ctx) = (None, None, None);
            D3D11CreateDeviceAndSwapChain(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&desc),
                Some(&mut sc),
                Some(&mut dev),
                None,
                Some(&mut ctx),
            )
            .unwrap();
            let (sc, dev, ctx): (IDXGISwapChain, ID3D11Device, ID3D11DeviceContext) =
                (sc.unwrap(), dev.unwrap(), ctx.unwrap());
            let bb: ID3D11Texture2D = sc.GetBuffer(0).unwrap();
            let mut rtv = None;
            dev.CreateRenderTargetView(&bb, None, Some(&mut rtv))
                .unwrap();
            let rtv = rtv.unwrap();
            let t0 = std::time::Instant::now();
            while t0.elapsed().as_secs() < 40 {
                ctx.ClearRenderTargetView(&rtv, &[1.0, 0.0, 0.0, 1.0]);
                let _ = sc.Present(1, DXGI_PRESENT(0));
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
        }
    }

    fn find_hook_dll() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("OBSR_HOOK_DLL").map(PathBuf::from) {
            return p.exists().then_some(p);
        }
        let exe = std::env::current_exe().ok()?;
        let deps = exe.parent()?;
        [
            deps.join("obsr_hook.dll"),
            deps.parent()?.join("obsr_hook.dll"),
        ]
        .into_iter()
        .find(|p| p.exists())
    }

    /// Spawn a D3D11 app, inject obsr_hook.dll into it and read its frames
    /// through the shared texture.
    #[test]
    fn injects_and_reads_frames() {
        if std::env::var_os("OBSR_REQUIRE_D3D").is_none() {
            return; // CI only (needs a GPU/WARP device and the built DLL)
        }
        let dll = find_hook_dll().expect("obsr_hook.dll not built");
        let exe = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(exe)
            .args([
                "--ignored",
                "--exact",
                "game_capture::tests::present_red_child",
                "--nocapture",
            ])
            .spawn()
            .unwrap();
        let pid = child.id();
        std::thread::sleep(std::time::Duration::from_secs(3));
        let r = (|| -> Result<(), String> {
            inject(pid, &dll)?;
            let dev = Device::new().map_err(|e| e.to_string())?;
            let t0 = std::time::Instant::now();
            loop {
                if let Some(shm) = open_shm(pid) {
                    let info = unsafe { &mut *shm.view };
                    unsafe { std::ptr::write_volatile(&mut info.keepalive, tick()) };
                    let s = unsafe { std::ptr::read_volatile(info) };
                    if s.frame > 2 && s.handle != 0 {
                        assert_eq!((s.width, s.height), (64, 48));
                        let tex = open_shared(&dev, s.handle).ok_or("OpenSharedResource failed")?;
                        let stage = dev
                            .staging(
                                64,
                                48,
                                windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(
                                    s.format as i32,
                                ),
                            )
                            .map_err(|e| e.to_string())?;
                        unsafe {
                            dev.context.CopyResource(&stage, &tex);
                            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                            dev.context
                                .Map(&stage, 0, D3D11_MAP_READ, 0, Some(&mut m))
                                .map_err(|e| e.to_string())?;
                            let px = std::slice::from_raw_parts(m.pData as *const u8, 4);
                            let got = [px[0], px[1], px[2]];
                            dev.context.Unmap(&stage, 0);
                            assert_eq!(got, [0, 0, 255], "BGRA red expected");
                        }
                        return Ok(());
                    }
                }
                if t0.elapsed().as_secs() > 20 {
                    return Err("no frames from the hook".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        })();
        let _ = child.kill();
        r.unwrap();
    }

    /// Child-process half of `injects_gl_and_reads_frames`: an OpenGL
    /// window (GDI generic is enough) clearing to green.
    #[test]
    #[ignore]
    fn present_gl_child() {
        use windows::Win32::Graphics::Gdi::GetDC;
        use windows::Win32::Graphics::OpenGL::*;
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::w!("STATIC"),
                windows::core::w!("obsr gl test"),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                40,
                30,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let dc = GetDC(hwnd);
            let pfd = PIXELFORMATDESCRIPTOR {
                nSize: std::mem::size_of::<PIXELFORMATDESCRIPTOR>() as u16,
                nVersion: 1,
                dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                iPixelType: PFD_TYPE_RGBA,
                cColorBits: 32,
                cAlphaBits: 8,
                ..Default::default()
            };
            let pf = ChoosePixelFormat(dc, &pfd);
            SetPixelFormat(dc, pf, &pfd).unwrap();
            let rc = wglCreateContext(dc).unwrap();
            wglMakeCurrent(dc, rc).unwrap();
            let t0 = std::time::Instant::now();
            while t0.elapsed().as_secs() < 40 {
                glClearColor(0.0, 1.0, 0.0, 1.0);
                glClear(GL_COLOR_BUFFER_BIT);
                let _ = SwapBuffers(dc);
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
        }
    }

    /// Inject into an OpenGL app and read its frames through shared memory.
    #[test]
    fn injects_gl_and_reads_frames() {
        if std::env::var_os("OBSR_REQUIRE_D3D").is_none() {
            return;
        }
        let dll = find_hook_dll().expect("obsr_hook.dll not built");
        let exe = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(exe)
            .args([
                "--ignored",
                "--exact",
                "game_capture::tests::present_gl_child",
                "--nocapture",
            ])
            .spawn()
            .unwrap();
        let pid = child.id();
        std::thread::sleep(std::time::Duration::from_secs(3));
        let r = (|| -> Result<(), String> {
            inject(pid, &dll)?;
            let t0 = std::time::Instant::now();
            loop {
                if let Some(shm) = open_shm(pid) {
                    let info = unsafe { &mut *shm.view };
                    unsafe { std::ptr::write_volatile(&mut info.keepalive, tick()) };
                    let s = unsafe { std::ptr::read_volatile(info) };
                    if s.frame > 2 && s.kind == KIND_SHMEM {
                        assert_eq!((s.width, s.height, s.api), (40, 30, 2));
                        let d = open_data(pid, s.serial).ok_or("data mapping")?;
                        let px = unsafe { std::slice::from_raw_parts(d.view, 4) };
                        assert_eq!([px[0], px[1], px[2]], [0, 255, 0], "BGRA green expected");
                        return Ok(());
                    }
                }
                if t0.elapsed().as_secs() > 20 {
                    return Err("no frames from the GL hook".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        })();
        let _ = child.kill();
        r.unwrap();
    }

    /// 32-bit target (WOW64): injection through obsr_inject32.exe with
    /// obsr_hook32.dll into a 32-bit OpenGL app (CI builds them for i686).
    #[test]
    fn injects_32bit_gl_and_reads_frames() {
        let Some(dir) = std::env::var_os("OBSR_HOOK32_DIR") else {
            return;
        };
        let child_exe = std::path::Path::new(&dir).join("obsr_gl_child32.exe");
        let mut child = std::process::Command::new(child_exe).spawn().unwrap();
        let pid = child.id();
        std::thread::sleep(std::time::Duration::from_secs(3));
        let r = (|| -> Result<(), String> {
            assert!(is_wow64(pid), "child is not 32-bit");
            inject(pid, std::path::Path::new("unused-for-32bit"))?;
            let t0 = std::time::Instant::now();
            let mut reinjected = false;
            loop {
                if let Some(shm) = open_shm(pid) {
                    let info = unsafe { &mut *shm.view };
                    unsafe { std::ptr::write_volatile(&mut info.keepalive, tick()) };
                    let s = unsafe { std::ptr::read_volatile(info) };
                    if s.frame > 2 && s.kind == KIND_SHMEM {
                        assert_eq!((s.width, s.height, s.api), (40, 30, 2));
                        let d = open_data(pid, s.serial).ok_or("data mapping")?;
                        let px = unsafe { std::slice::from_raw_parts(d.view, 4) };
                        assert_eq!([px[0], px[1], px[2]], [0, 255, 0], "BGRA green expected");
                        return Ok(());
                    }
                }
                if t0.elapsed().as_secs() > 20 && !reinjected {
                    // slow runner: the first injection can miss; try once more
                    reinjected = true;
                    let _ = inject(pid, std::path::Path::new("unused-for-32bit"));
                }
                if t0.elapsed().as_secs() > 45 {
                    return Err("no frames from the 32-bit GL hook".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        })();
        let _ = child.kill();
        r.unwrap();
    }

    /// Child-process half of `injects_d3d12_and_reads_frames`: a D3D12 flip
    /// swap chain cleared to blue every frame.
    #[test]
    #[ignore]
    fn present_d3d12_child() {
        use windows::Win32::Graphics::Direct3D::*;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::*;
        use windows::Win32::Graphics::Dxgi::*;
        use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::w!("STATIC"),
                windows::core::w!("obsr d3d12 test"),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                64,
                48,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let factory: IDXGIFactory4 = CreateDXGIFactory1().unwrap();
            let mut dev: Option<ID3D12Device> = None;
            if D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut dev).is_err() {
                let warp: IDXGIAdapter = factory.EnumWarpAdapter().unwrap();
                D3D12CreateDevice(&warp, D3D_FEATURE_LEVEL_11_0, &mut dev).unwrap();
            }
            let dev = dev.unwrap();
            let queue: ID3D12CommandQueue = dev
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .unwrap();
            let sc: IDXGISwapChain3 = factory
                .CreateSwapChainForHwnd(
                    &queue,
                    hwnd,
                    &DXGI_SWAP_CHAIN_DESC1 {
                        Width: 64,
                        Height: 48,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: 2,
                        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                        ..Default::default()
                    },
                    None,
                    None,
                )
                .unwrap()
                .cast()
                .unwrap();
            let heap: ID3D12DescriptorHeap = dev
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 2,
                    ..Default::default()
                })
                .unwrap();
            let step =
                dev.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            let base = heap.GetCPUDescriptorHandleForHeapStart();
            let mut bufs = Vec::new();
            for i in 0..2u32 {
                let b: ID3D12Resource = sc.GetBuffer(i).unwrap();
                let h = D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: base.ptr + i as usize * step,
                };
                dev.CreateRenderTargetView(&b, None, h);
                bufs.push((b, h));
            }
            let alloc: ID3D12CommandAllocator = dev
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let list: ID3D12GraphicsCommandList = dev
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .unwrap();
            list.Close().unwrap();
            let fence: ID3D12Fence = dev.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let ev = CreateEventW(None, false, false, None).unwrap();
            let mut fv = 0u64;
            let barrier = |r: &ID3D12Resource, a, b| D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: std::mem::transmute_copy(r),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: a,
                        StateAfter: b,
                    }),
                },
            };
            let t0 = std::time::Instant::now();
            while t0.elapsed().as_secs() < 40 {
                let (b, h) = &bufs[sc.GetCurrentBackBufferIndex() as usize];
                alloc.Reset().unwrap();
                list.Reset(&alloc, None).unwrap();
                list.ResourceBarrier(&[barrier(
                    b,
                    D3D12_RESOURCE_STATE_PRESENT,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                )]);
                list.ClearRenderTargetView(*h, &[0.0, 0.0, 1.0, 1.0], None);
                list.ResourceBarrier(&[barrier(
                    b,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PRESENT,
                )]);
                list.Close().unwrap();
                queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
                let _ = sc.Present(1, DXGI_PRESENT(0));
                fv += 1;
                queue.Signal(&fence, fv).unwrap();
                if fence.GetCompletedValue() < fv {
                    fence.SetEventOnCompletion(fv, ev).unwrap();
                    WaitForSingleObject(ev, 1000);
                }
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
        }
    }

    /// Inject the hook into a D3D12 app and read its frames by name.
    #[test]
    fn injects_d3d12_and_reads_frames() {
        if std::env::var_os("OBSR_REQUIRE_D3D").is_none() {
            return;
        }
        let dll = find_hook_dll().expect("obsr_hook.dll not built");
        let exe = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(exe)
            .args([
                "--ignored",
                "--exact",
                "game_capture::tests::present_d3d12_child",
                "--nocapture",
            ])
            .spawn()
            .unwrap();
        let pid = child.id();
        std::thread::sleep(std::time::Duration::from_secs(3));
        let r = (|| -> Result<(), String> {
            inject(pid, &dll)?;
            let dev = Device::new().map_err(|e| e.to_string())?;
            let t0 = std::time::Instant::now();
            let mut last = String::new();
            loop {
                if let Some(shm) = open_shm(pid) {
                    let info = unsafe { &mut *shm.view };
                    unsafe { std::ptr::write_volatile(&mut info.keepalive, tick()) };
                    let s = unsafe { std::ptr::read_volatile(info) };
                    last = format!(
                        "kind {} api {} frame {} serial {} step {} hr {:#x}",
                        s.kind, s.api, s.frame, s.serial, s.step, s.hresult
                    );
                    if s.frame > 2 && s.kind == KIND_SHTEX_NAMED {
                        assert_eq!((s.width, s.height, s.api), (64, 48, 4));
                        let tex = open_named_r(&dev, &texture_name(pid, s.serial))
                            .map_err(|e| format!("OpenSharedResourceByName failed: {e}"))?;
                        let stage = dev
                            .staging(
                                64,
                                48,
                                windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(
                                    s.format as i32,
                                ),
                            )
                            .map_err(|e| e.to_string())?;
                        unsafe {
                            dev.context.CopyResource(&stage, &tex);
                            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                            dev.context
                                .Map(&stage, 0, D3D11_MAP_READ, 0, Some(&mut m))
                                .map_err(|e| e.to_string())?;
                            let px = std::slice::from_raw_parts(m.pData as *const u8, 4);
                            let got = [px[0], px[1], px[2]];
                            dev.context.Unmap(&stage, 0);
                            assert_eq!(got, [255, 0, 0], "BGRA blue expected");
                        }
                        return Ok(());
                    }
                }
                if t0.elapsed().as_secs() > 25 {
                    return Err(format!("no D3D12 frames from the hook ({last})"));
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        })();
        let _ = child.kill();
        r.unwrap();
    }
}

/// Register the Vulkan capture layer for this user (OBS installs
/// obs-vulkan64.json / obs-vulkan32.json as implicit layers). HKCU, so no
/// elevation; the loader only maps the DLL into Vulkan applications and the
/// layer does nothing until a capture asks for frames.
pub fn register_vulkan_layer() {
    use windows::Win32::System::Registry::*;
    let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) else {
        return;
    };
    for (dll, json) in [("obsr_vklayer.dll", "obsr-vulkan64.json"), ("obsr_vklayer32.dll", "obsr-vulkan32.json")] {
        let dll = dir.join(dll);
        if !dll.exists() {
            continue;
        }
        let json = dir.join(json);
        let body = obsr_vklayer::manifest(&dll.display().to_string());
        if std::fs::read_to_string(&json).ok().as_deref() != Some(body.as_str())
            && std::fs::write(&json, &body).is_err()
        {
            log::warn!("vulkan layer: cannot write {}", json.display());
            continue;
        }
        unsafe {
            let mut k = HKEY::default();
            if RegCreateKeyExW(
                HKEY_CURRENT_USER,
                windows::core::w!("Software\\Khronos\\Vulkan\\ImplicitLayers"),
                0,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut k,
                None,
            )
            .is_ok()
            {
                let name: Vec<u16> = json.display().to_string().encode_utf16().chain([0]).collect();
                let zero = 0u32.to_le_bytes();
                let _ = RegSetValueExW(k, PCWSTR(name.as_ptr()), 0, REG_DWORD, Some(&zero));
                let _ = RegCloseKey(k);
            }
        }
    }
}
