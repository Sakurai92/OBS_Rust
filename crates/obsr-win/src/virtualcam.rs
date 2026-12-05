//! Virtual camera output (port of plugins/win-dshow virtualcam output +
//! shared-memory-queue.c). Frames are written as NV12 into the
//! `OBSVirtualCamVideo` shared-memory queue that OBS' DirectShow / Media
//! Foundation "OBS Virtual Camera" module reads, so the camera shows up in
//! other apps whenever that module is registered (it ships with OBS
//! Studio) or obs-rust's own `obsr_vcam.dll` (crates/obsr-vcam), which
//! `install_module` registers with an elevated regsvr32 like OBS'
//! virtualcam-install.bat.

use std::sync::atomic::{AtomicU32, Ordering};
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, HKEY, HKEY_CLASSES_ROOT, KEY_READ,
};

const STATE_STARTING: u32 = 1;
const STATE_READY: u32 = 2;
const STATE_STOPPING: u32 = 3;

#[repr(C)]
pub struct QueueHeader {
    pub write_idx: AtomicU32,
    pub read_idx: AtomicU32,
    pub state: AtomicU32,
    pub offsets: [u32; 3],
    pub kind: u32,
    pub cx: u32,
    pub cy: u32,
    pub interval: u64,
    pub reserved: [u32; 8],
}

fn align32(v: usize) -> usize {
    (v + 31) & !31
}

/// Queue layout: header, then 3 × (u64 timestamp + NV12 frame), 32-aligned.
pub fn layout(cx: u32, cy: u32) -> ([u32; 3], usize) {
    let frame = cx as usize * cy as usize * 3 / 2;
    let mut size = align32(std::mem::size_of::<QueueHeader>());
    let mut offs = [0u32; 3];
    for o in offs.iter_mut() {
        *o = size as u32;
        size = align32(size + 8 + frame);
    }
    (offs, size)
}

pub struct VirtualCam {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    cx: u32,
    cy: u32,
}

unsafe impl Send for VirtualCam {}
unsafe impl Sync for VirtualCam {}

/// CLSID_OBS_VirtualVideo registered by OBS' virtual camera module.
pub fn module_installed() -> bool {
    unsafe {
        let mut k = HKEY::default();
        let ok = RegOpenKeyExW(
            HKEY_CLASSES_ROOT,
            w!("CLSID\\{A3FCE0F5-3493-419F-958A-ABA1250EC20B}"),
            0,
            KEY_READ,
            &mut k,
        )
        .is_ok();
        if ok {
            let _ = RegCloseKey(k);
        }
        ok
    }
}

/// The virtual camera module DLLs shipped next to the executable:
/// (64-bit, 32-bit).
pub fn module_paths() -> (Option<std::path::PathBuf>, Option<std::path::PathBuf>) {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    let f = |n: &str| Some(dir.join(n)).filter(|p| p.exists());
    (f("obsr_vcam.dll"), f("obsr_vcam32.dll"))
}

fn run_elevated(exe: &str, args: &str) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    let (verb, file, params) = (
        HSTRING::from("runas"),
        HSTRING::from(exe),
        HSTRING::from(args),
    );
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: windows::core::PCWSTR(verb.as_ptr()),
        lpFile: windows::core::PCWSTR(file.as_ptr()),
        lpParameters: windows::core::PCWSTR(params.as_ptr()),
        nShow: 0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info).map_err(|e| format!("{e}"))?;
        if !info.hProcess.is_invalid() {
            WaitForSingleObject(info.hProcess, INFINITE);
            let _ = CloseHandle(info.hProcess);
        }
    }
    Ok(())
}

/// Register the bundled module(s) (UAC prompt), like OBS' first virtual
/// camera start: `regsvr32 /s` for the 64-bit DLL and, through SysWOW64,
/// the 32-bit one.
pub fn install_module() -> Result<(), String> {
    let (m64, m32) = module_paths();
    let m64 = m64.ok_or("obsr_vcam.dll が見つかりません")?;
    let win = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let mut cmd = format!(
        "/c \"\"{win}\\System32\\regsvr32.exe\" /s \"{}\"",
        m64.display()
    );
    if let Some(m32) = m32 {
        cmd += &format!(
            " & \"{win}\\SysWOW64\\regsvr32.exe\" /s \"{}\"",
            m32.display()
        );
    }
    cmd += "\"";
    run_elevated(&format!("{win}\\System32\\cmd.exe"), &cmd)?;
    if module_installed() {
        Ok(())
    } else {
        Err("仮想カメラの登録が完了しませんでした".into())
    }
}

/// `regsvr32 /u` (Tools > virtual camera uninstall).
pub fn uninstall_module() -> Result<(), String> {
    let (m64, m32) = module_paths();
    let win = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let mut parts = Vec::new();
    if let Some(m) = m64 {
        parts.push(format!(
            "\"{win}\\System32\\regsvr32.exe\" /u /s \"{}\"",
            m.display()
        ));
    }
    if let Some(m) = m32 {
        parts.push(format!(
            "\"{win}\\SysWOW64\\regsvr32.exe\" /u /s \"{}\"",
            m.display()
        ));
    }
    if parts.is_empty() {
        return Err("obsr_vcam.dll が見つかりません".into());
    }
    run_elevated(
        &format!("{win}\\System32\\cmd.exe"),
        &format!("/c \"{}\"", parts.join(" & ")),
    )
}

impl VirtualCam {
    /// video_queue_create; `interval` is the frame time in 100 ns units.
    pub fn start(cx: u32, cy: u32, interval: u64) -> Result<Self, String> {
        let (offs, size) = layout(cx, cy);
        unsafe {
            let handle = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                size as u32,
                w!("OBSVirtualCamVideo"),
            )
            .map_err(|e| format!("CreateFileMapping: {e}"))?;
            let view = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, 0);
            if view.Value.is_null() {
                let _ = CloseHandle(handle);
                return Err("MapViewOfFile failed (virtual camera already in use?)".into());
            }
            let h = &mut *(view.Value as *mut QueueHeader);
            h.offsets = offs;
            h.kind = 0; // SHARED_QUEUE_TYPE_VIDEO
            h.cx = cx;
            h.cy = cy;
            h.interval = interval;
            h.write_idx.store(0, Ordering::SeqCst);
            h.read_idx.store(0, Ordering::SeqCst);
            h.state.store(STATE_STARTING, Ordering::SeqCst);
            Ok(Self {
                handle,
                view,
                cx,
                cy,
            })
        }
    }

    /// video_queue_write: NV12 planes (y, uv) with their line sizes.
    pub fn write(&self, planes: &[Vec<u8>], linesize: &[u32], timestamp: u64) {
        if planes.len() < 2 {
            return;
        }
        unsafe {
            let base = self.view.Value as *mut u8;
            let h = &*(base as *const QueueHeader);
            let inc = h.write_idx.load(Ordering::SeqCst).wrapping_add(1);
            let idx = (inc % 3) as usize;
            let p = base.add(h.offsets[idx] as usize);
            (p as *mut u64).write_unaligned(timestamp);
            let mut dst = p.add(8);
            let (w, hgt) = (self.cx as usize, self.cy as usize);
            for (plane, rows) in [(0usize, hgt), (1, hgt / 2)] {
                let ls = linesize.get(plane).copied().unwrap_or(w as u32) as usize;
                let src = &planes[plane];
                for r in 0..rows {
                    let s = &src[(r * ls).min(src.len())..((r * ls) + w).min(src.len())];
                    std::ptr::copy_nonoverlapping(s.as_ptr(), dst, s.len());
                    dst = dst.add(w);
                }
            }
            h.read_idx.store(inc, Ordering::SeqCst);
            h.write_idx.store(inc, Ordering::SeqCst);
            h.state.store(STATE_READY, Ordering::SeqCst);
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.cx, self.cy)
    }
}

impl Drop for VirtualCam {
    fn drop(&mut self) {
        unsafe {
            let h = &*(self.view.Value as *const QueueHeader);
            h.state.store(STATE_STOPPING, Ordering::SeqCst);
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_matches_obs_layout() {
        // struct queue_header in shared-memory-queue.c is 80 bytes
        assert_eq!(std::mem::size_of::<QueueHeader>(), 80);
        let (offs, size) = layout(4, 2);
        assert_eq!(offs[0], 96);
        assert!(size >= offs[2] as usize + 8 + 12);
    }

    #[test]
    fn writes_frames_readable_through_mapping() {
        let vc = VirtualCam::start(4, 2, 333333).unwrap();
        let y = vec![7u8; 8];
        let uv = vec![9u8; 4];
        vc.write(&[y, uv], &[4, 4], 42);
        unsafe {
            let h = &*(vc.view.Value as *const QueueHeader);
            assert_eq!(h.state.load(Ordering::SeqCst), STATE_READY);
            let i = h.write_idx.load(Ordering::SeqCst) % 3;
            let p = (vc.view.Value as *const u8).add(h.offsets[i as usize] as usize);
            assert_eq!((p as *const u64).read_unaligned(), 42);
            assert_eq!(*p.add(8), 7);
            assert_eq!(*p.add(8 + 8), 9);
        }
    }
}
