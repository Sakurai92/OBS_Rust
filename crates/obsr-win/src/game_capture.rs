//! "game_capture" (plugins/win-capture/game-capture.c): talks to OBS' own
//! graphics hook (graphics-hook64/32.dll, injected with inject-helper) using
//! the same named objects, shared memory layout (graphics-hook-info.h) and
//! shared-texture / shared-memory frame transport as OBS Studio. The hook
//! binaries are taken from an installed OBS Studio; without them (or when the
//! hook can't attach) the target window is captured with Windows Graphics
//! Capture instead.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture::{self, CaptureTarget, WgcCapture};
use crate::compositor::AlphaMode;
use crate::d3d::Device;
use crate::sources::VideoInput;

const HOOK_VER_MAJOR: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct GraphicsOffsets {
    d3d8_present: u32,
    d3d9: [u32; 5],
    dxgi: [u32; 3], // present, resize, present1
    ddraw: [u32; 8],
    dxgi2_release: u32,
    d3d12_execute: u32,
}

#[repr(C)]
struct HookInfo {
    hook_ver_major: u32,
    hook_ver_minor: u32,
    capture_type: u32, // 0 memory, 1 texture
    window: u32,
    format: u32,
    cx: u32,
    cy: u32,
    unused_base_cx: u32,
    unused_base_cy: u32,
    pitch: u32,
    map_id: u32,
    map_size: u32,
    flip: bool,
    frame_interval: u64,
    unused_use_scale: bool,
    force_shmem: bool,
    capture_overlay: bool,
    allow_srgb_alias: bool,
    offsets: GraphicsOffsets,
    reserved: [u32; 126],
}
const _: () = assert!(std::mem::size_of::<HookInfo>() == 648);

#[repr(C)]
struct ShmemData {
    last_tex: i32,
    tex1_offset: u32,
    tex2_offset: u32,
}

/// Folder with graphics-hook64.dll etc. of an installed OBS Studio.
pub fn hook_dir() -> Option<PathBuf> {
    static D: OnceLock<Option<PathBuf>> = OnceLock::new();
    D.get_or_init(|| {
        let mut cands = Vec::new();
        if let Some(p) = registry_default(r"SOFTWARE\OBS Studio") {
            cands.push(PathBuf::from(p));
        }
        for v in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
            if let Ok(p) = std::env::var(v) {
                cands.push(PathBuf::from(p).join("obs-studio"));
            }
        }
        if let Ok(p) = std::env::var("OBS_HOOK_DIR") {
            cands.insert(0, PathBuf::from(p));
        }
        cands.into_iter().find_map(|c| {
            let d = if c.join("graphics-hook64.dll").exists() {
                c
            } else {
                c.join(r"data\obs-plugins\win-capture")
            };
            d.join("graphics-hook64.dll").exists().then_some(d)
        })
    })
    .clone()
}

fn registry_default(key: &str) -> Option<String> {
    use windows::Win32::System::Registry::*;
    unsafe {
        let mut buf = [0u16; 512];
        let mut len = (buf.len() * 2) as u32;
        let r = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &HSTRING::from(key),
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        );
        r.is_ok()
            .then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
    }
}

/// get-graphics-offsets{32,64}.exe output → offsets (cached).
fn offsets(is32: bool) -> GraphicsOffsets {
    static O: OnceLock<[GraphicsOffsets; 2]> = OnceLock::new();
    O.get_or_init(|| {
        let load = |bits: &str| {
            let Some(dir) = hook_dir() else {
                return GraphicsOffsets::default();
            };
            let exe = dir.join(format!("get-graphics-offsets{bits}.exe"));
            let mut cmd = std::process::Command::new(exe);
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            match cmd.output() {
                Ok(o) => parse_offsets(&String::from_utf8_lossy(&o.stdout)),
                Err(e) => {
                    log::warn!("game capture: get-graphics-offsets{bits}: {e}");
                    GraphicsOffsets::default()
                }
            }
        };
        [load("64"), load("32")]
    })[is32 as usize]
}

fn parse_offsets(s: &str) -> GraphicsOffsets {
    let mut o = GraphicsOffsets::default();
    let mut sec = String::new();
    for line in s.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            sec = line.trim_matches(['[', ']']).to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        let n = if let Some(h) = v.strip_prefix("0x") {
            u32::from_str_radix(h, 16).unwrap_or(0)
        } else {
            v.parse::<u64>().unwrap_or(0) as u32
        };
        match (sec.as_str(), k.trim()) {
            ("d3d8", "present") => o.d3d8_present = n,
            ("d3d9", "present") => o.d3d9[0] = n,
            ("d3d9", "present_ex") => o.d3d9[1] = n,
            ("d3d9", "present_swap") => o.d3d9[2] = n,
            ("d3d9", "d3d9_clsoff") => o.d3d9[3] = n,
            ("d3d9", "is_d3d9ex_clsoff") => o.d3d9[4] = n,
            ("dxgi", "present") => o.dxgi[0] = n,
            ("dxgi", "resize") => o.dxgi[1] = n,
            ("dxgi", "present1") => o.dxgi[2] = n,
            ("dxgi", "release") => o.dxgi2_release = n,
            _ => {}
        }
    }
    o
}

fn name(base: &str, pid: u32) -> HSTRING {
    HSTRING::from(format!("{base}{pid}"))
}

/// One attachment of the hook to a process.
struct Hook {
    pid: u32,
    keepalive: HANDLE,
    info_map: Option<HANDLE>,
    info: *mut HookInfo,
    events: Option<[HANDLE; 5]>, // restart, stop, init, ready, exit
    mutexes: Option<[HANDLE; 2]>,
    data_map: Option<HANDLE>,
    data: *mut u8,
    shtex: Option<ID3D11Texture2D>,
    shmem_tex: Option<ID3D11Texture2D>,
    started: Instant,
    ready: bool,
}

unsafe impl Send for Hook {}

impl Hook {
    fn start(pid: u32, tid: u32, anticheat: bool) -> Result<Hook, String> {
        let dir = hook_dir()
            .ok_or("OBS Studio のゲームキャプチャフック（graphics-hook64.dll）が見つかりません")?;
        unsafe {
            let keepalive = CreateMutexW(None, false, &name("CaptureHook_KeepAlive", pid))
                .map_err(|e| e.to_string())?;
            let mut h = Hook {
                pid,
                keepalive,
                info_map: None,
                info: std::ptr::null_mut(),
                events: None,
                mutexes: None,
                data_map: None,
                data: std::ptr::null_mut(),
                shtex: None,
                shmem_tex: None,
                started: Instant::now(),
                ready: false,
            };
            // already hooked: just ask it to restart
            if let Ok(e) = OpenEventW(
                EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE,
                false,
                &name("CaptureHook_Restart", pid),
            ) {
                let _ = SetEvent(e);
                let _ = CloseHandle(e);
                return Ok(h);
            }
            let is32 = is_32bit(pid);
            let bits = if is32 { "32" } else { "64" };
            let helper = dir.join(format!("inject-helper{bits}.exe"));
            let dll = dir.join(format!("graphics-hook{bits}.dll"));
            let cmd = format!(
                "\"{}\" \"{}\" {} {}",
                helper.display(),
                dll.display(),
                anticheat as u32,
                if anticheat { tid } else { pid }
            );
            let mut cmdw: Vec<u16> = cmd.encode_utf16().chain(Some(0)).collect();
            let si = STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOW>() as u32,
                ..Default::default()
            };
            let mut pi = PROCESS_INFORMATION::default();
            CreateProcessW(
                &HSTRING::from(helper.as_os_str()),
                PWSTR(cmdw.as_mut_ptr()),
                None,
                None,
                false,
                CREATE_NO_WINDOW,
                None,
                None,
                &si,
                &mut pi,
            )
            .map_err(|e| format!("inject-helper: {e}"))?;
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
            log::info!("game capture: injecting {} into pid {pid}", dll.display());
            h.started = Instant::now();
            Ok(h)
        }
    }

    /// Called every frame: finishes the hand-shake, then returns the frame.
    fn poll(
        &mut self,
        dev: &Device,
        opts: &Opts,
    ) -> Result<Option<(ID3D11Texture2D, u32, u32)>, String> {
        unsafe {
            if self.mutexes.is_none() {
                let m1 = OpenMutexW(
                    SYNCHRONIZATION_SYNCHRONIZE,
                    false,
                    &name("CaptureHook_TextureMutex1", self.pid),
                );
                let m2 = OpenMutexW(
                    SYNCHRONIZATION_SYNCHRONIZE,
                    false,
                    &name("CaptureHook_TextureMutex2", self.pid),
                );
                match (m1, m2) {
                    (Ok(a), Ok(b)) => self.mutexes = Some([a, b]),
                    _ => {
                        if self.started.elapsed() > Duration::from_secs(15) {
                            return Err("フックが読み込まれませんでした".into());
                        }
                        return Ok(None); // hook not loaded yet
                    }
                }
            }
            if self.info.is_null() {
                let map = OpenFileMappingW(
                    FILE_MAP_READ.0 | FILE_MAP_WRITE.0,
                    false,
                    &name("CaptureHook_HookInfo", self.pid),
                )
                .map_err(|e| format!("hook info: {e}"))?;
                let view = MapViewOfFile(
                    map,
                    FILE_MAP_ALL_ACCESS,
                    0,
                    0,
                    std::mem::size_of::<HookInfo>(),
                );
                if view.Value.is_null() {
                    let _ = CloseHandle(map);
                    return Err("hook info: map failed".into());
                }
                self.info_map = Some(map);
                self.info = view.Value as *mut HookInfo;
                let hi = &mut *self.info;
                hi.offsets = offsets(is_32bit(self.pid));
                hi.capture_overlay = opts.capture_overlays;
                hi.force_shmem = opts.force_shmem;
                hi.unused_use_scale = false;
                hi.allow_srgb_alias = true;
                hi.frame_interval = if opts.limit_framerate {
                    opts.frame_interval
                } else {
                    opts.frame_interval / 2
                };
            }
            if self.events.is_none() {
                let ev = |b: &str| {
                    OpenEventW(
                        EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE,
                        false,
                        &name(b, self.pid),
                    )
                };
                let all = [
                    ev("CaptureHook_Restart"),
                    ev("CaptureHook_Stop"),
                    ev("CaptureHook_Initialize"),
                    ev("CaptureHook_HookReady"),
                    ev("CaptureHook_Exit"),
                ];
                if all.iter().any(|e| e.is_err()) {
                    return Ok(None);
                }
                let e = all.map(|e| e.unwrap());
                let _ = SetEvent(e[2]); // hook_init
                self.events = Some(e);
            }
            let ev = self.events.unwrap();
            if WaitForSingleObject(ev[4], 0) == WAIT_OBJECT_0 {
                return Err("フックが終了しました".into());
            }
            if WaitForSingleObject(ev[3], 0) == WAIT_OBJECT_0 {
                self.ready = self.init_data(dev)?;
            }
            if !self.ready {
                return Ok(None);
            }
            let hi = &*self.info;
            if hi.hook_ver_major > HOOK_VER_MAJOR {
                return Err(format!(
                    "未対応のフックのバージョン {}.{}",
                    hi.hook_ver_major, hi.hook_ver_minor
                ));
            }
            if let Some(t) = &self.shtex {
                return Ok(Some((t.clone(), hi.cx, hi.cy)));
            }
            // shared memory: copy the newest of the two textures
            let shm = &*(self.data as *const ShmemData);
            let idx = shm.last_tex;
            if !(0..2).contains(&idx) {
                return Ok(None);
            }
            let m = self.mutexes.unwrap()[idx as usize];
            if WaitForSingleObject(m, 0) == WAIT_OBJECT_0 {
                let off = if idx == 0 {
                    shm.tex1_offset
                } else {
                    shm.tex2_offset
                };
                if let Some(t) = &self.shmem_tex {
                    dev.context.UpdateSubresource(
                        t,
                        0,
                        None,
                        self.data.add(off as usize) as _,
                        hi.pitch,
                        0,
                    );
                }
                let _ = ReleaseMutex(m);
            }
            Ok(self.shmem_tex.clone().map(|t| (t, hi.cx, hi.cy)))
        }
    }

    unsafe fn init_data(&mut self, dev: &Device) -> Result<bool, String> {
        let hi = &*self.info;
        if let Some(m) = self.data_map.take() {
            if !self.data.is_null() {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.data as _,
                });
            }
            let _ = CloseHandle(m);
        }
        self.data = std::ptr::null_mut();
        self.shtex = None;
        self.shmem_tex = None;
        let map_name = HSTRING::from(format!(
            "CaptureHook_Texture_{}_{}",
            hi.window as u64, hi.map_id
        ));
        let Ok(map) = OpenFileMappingW(FILE_MAP_READ.0 | FILE_MAP_WRITE.0, false, &map_name) else {
            return Ok(false);
        };
        let view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, hi.map_size as usize);
        if view.Value.is_null() {
            let _ = CloseHandle(map);
            return Err("texture map failed".into());
        }
        self.data_map = Some(map);
        self.data = view.Value as *mut u8;
        if hi.capture_type == 1 {
            let handle = *(self.data as *const u32);
            let mut tex: Option<ID3D11Texture2D> = None;
            dev.device
                .OpenSharedResource(HANDLE(handle as usize as *mut _), &mut tex)
                .map_err(|e| format!("shared texture: {e}"))?;
            self.shtex = tex;
            log::info!("game capture: shared texture {}x{}", hi.cx, hi.cy);
        } else {
            let fmt = DXGI_FORMAT(hi.format as i32);
            self.shmem_tex = Some(
                dev.texture(hi.cx, hi.cy, fmt, D3D11_BIND_SHADER_RESOURCE)
                    .map_err(|e| e.to_string())?,
            );
            log::info!("game capture: shared memory {}x{}", hi.cx, hi.cy);
        }
        Ok(true)
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        unsafe {
            if let Some(e) = self.events {
                let _ = SetEvent(e[1]); // hook_stop
                for h in e {
                    let _ = CloseHandle(h);
                }
            }
            if !self.data.is_null() {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.data as _,
                });
            }
            if let Some(m) = self.data_map {
                let _ = CloseHandle(m);
            }
            if !self.info.is_null() {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.info as _,
                });
            }
            if let Some(m) = self.info_map {
                let _ = CloseHandle(m);
            }
            if let Some(m) = self.mutexes {
                for h in m {
                    let _ = CloseHandle(h);
                }
            }
            let _ = CloseHandle(self.keepalive);
        }
    }
}

fn is_32bit(pid: u32) -> bool {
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

struct Opts {
    mode: String,
    window: String,
    cursor: bool,
    force_shmem: bool,
    capture_overlays: bool,
    limit_framerate: bool,
    anticheat: bool,
    transparency: bool,
    frame_interval: u64,
}

/// OBS' "any fullscreen application" rule: the foreground window covers
/// its whole monitor and isn't the desktop or a normal maximized window.
fn fullscreen_window() -> Option<HWND> {
    unsafe {
        let w = GetForegroundWindow();
        if w.0.is_null() {
            return None;
        }
        let mut r = RECT::default();
        GetWindowRect(w, &mut r).ok()?;
        let style = GetWindowLongW(w, GWL_STYLE) as u32;
        if style & WS_MAXIMIZE.0 != 0 && style & WS_CAPTION.0 == WS_CAPTION.0 {
            return None;
        }
        let mon = MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return None;
        }
        let m = mi.rcMonitor;
        let near = |a: i32, b: i32| (a - b).abs() <= 2;
        if !(near(r.left, m.left)
            && near(r.top, m.top)
            && near(r.right, m.right)
            && near(r.bottom, m.bottom))
        {
            return None;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(w, &mut cls);
        let cls = String::from_utf16_lossy(&cls[..n.max(0) as usize]);
        if matches!(cls.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd") {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(w, Some(&mut pid));
        (pid != std::process::id()).then_some(w)
    }
}

pub struct GameCapture {
    dev: Device,
    opts: Opts,
    target: Option<isize>,
    hook: Option<Hook>,
    wgc: Option<WgcCapture>,
    retry_at: Option<Instant>,
    last_check: Option<Instant>,
}

impl GameCapture {
    pub fn new(
        dev: &Device,
        s: &serde_json::Map<String, serde_json::Value>,
        fps_num: u32,
        fps_den: u32,
    ) -> Self {
        let b = |k: &str, d: bool| s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
        let st = |k: &str, d: &str| s.get(k).and_then(|v| v.as_str()).unwrap_or(d).to_string();
        Self {
            dev: dev.clone(),
            opts: Opts {
                mode: st("capture_mode", "any_fullscreen"),
                window: st("window", ""),
                cursor: b("capture_cursor", true),
                force_shmem: b("sli_compatibility", false),
                capture_overlays: b("capture_overlays", false),
                limit_framerate: b("limit_framerate", false),
                anticheat: b("anti_cheat_hook", true),
                transparency: b("allow_transparency", false),
                frame_interval: fps_den.max(1) as u64 * 1_000_000_000 / fps_num.max(1) as u64,
            },
            target: None,
            hook: None,
            wgc: None,
            retry_at: None,
            last_check: None,
        }
    }

    fn find_target(&self) -> Option<isize> {
        match self.opts.mode.as_str() {
            "window" => capture::find_window(&self.opts.window).map(|w| w.hwnd),
            _ => fullscreen_window().map(|h| h.0 as isize),
        }
    }

    fn start_for(&mut self, hwnd: isize) {
        self.hook = None;
        self.wgc = None;
        let (mut pid, tid);
        unsafe {
            pid = 0;
            tid = GetWindowThreadProcessId(HWND(hwnd as _), Some(&mut pid));
        }
        if hook_dir().is_some() {
            match Hook::start(pid, tid, self.opts.anticheat) {
                Ok(h) => {
                    self.hook = Some(h);
                    return;
                }
                Err(e) => log::warn!("game capture: {e}"),
            }
        }
        self.fallback(hwnd);
    }

    fn fallback(&mut self, hwnd: isize) {
        self.hook = None;
        match WgcCapture::start(&self.dev, CaptureTarget::Window(hwnd), self.opts.cursor) {
            Ok(c) => {
                log::info!("game capture: using window capture (WGC) for {hwnd:#x}");
                self.wgc = Some(c);
            }
            Err(e) => log::warn!("game capture: {e}"),
        }
    }
}

impl VideoInput for GameCapture {
    fn frame(&mut self) -> Option<(ID3D11Texture2D, u32, u32, AlphaMode)> {
        // re-evaluate the target a few times per second (hook_rate "normal")
        let now = Instant::now();
        if self
            .last_check
            .is_none_or(|t| now - t > Duration::from_millis(250))
        {
            self.last_check = Some(now);
            let t = self.find_target();
            let alive = self
                .target
                .is_some_and(|h| unsafe { IsWindow(HWND(h as _)).as_bool() });
            match t {
                Some(h)
                    if Some(h) != self.target
                        && (self.opts.mode == "window"
                            || !alive
                            || self.hook.is_none() && self.wgc.is_none()) =>
                {
                    self.target = Some(h);
                    self.start_for(h);
                }
                None if !alive => {
                    self.target = None;
                    self.hook = None;
                    self.wgc = None;
                }
                _ => {}
            }
            if self.hook.is_none() && self.wgc.is_none() {
                if let (Some(h), Some(at)) = (self.target, self.retry_at) {
                    if now >= at {
                        self.retry_at = None;
                        self.start_for(h);
                    }
                }
            }
        }
        let alpha = if self.opts.transparency {
            AlphaMode::Straight
        } else {
            AlphaMode::Opaque
        };
        if let Some(h) = &mut self.hook {
            match h.poll(&self.dev, &self.opts) {
                Ok(Some((t, w, hh))) => return Some((t, w, hh, alpha)),
                Ok(None) => return None,
                Err(e) => {
                    log::warn!("game capture: {e}");
                    let target = self.target;
                    self.hook = None;
                    // hook couldn't attach: capture the window instead, retry the hook later
                    if let Some(t) = target {
                        self.fallback(t);
                    }
                    self.retry_at = Some(now + Duration::from_secs(10));
                }
            }
        }
        self.wgc.as_mut().and_then(|c| c.frame())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_offsets_ini() {
        let o = super::parse_offsets("[d3d8]\npresent=0x1234\n[d3d9]\npresent=100\npresent_ex=200\npresent_swap=300\nd3d9_clsoff=0x10\nis_d3d9ex_clsoff=0x20\n[dxgi]\npresent=0xabc\npresent1=0xdef\nresize=0x99\nrelease=0x7\n");
        assert_eq!(o.d3d8_present, 0x1234);
        assert_eq!(o.d3d9, [100, 200, 300, 0x10, 0x20]);
        assert_eq!(o.dxgi, [0xabc, 0x99, 0xdef]);
        assert_eq!(o.dxgi2_release, 7);
    }
}
