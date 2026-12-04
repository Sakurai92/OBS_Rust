//! Shared state for every hooked API: the info mapping and the shared-memory
//! frame path used by OpenGL and D3D9 (OBS: shmem capture).

use crate::{data_mapping_name, mapping_name, HookInfo, HOOK_MAGIC, HOOK_VERSION, KIND_SHMEM};
use std::sync::Mutex;
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::GetCurrentProcessId;

pub struct Info {
    _map: HANDLE,
    pub view: *mut HookInfo,
}
unsafe impl Send for Info {}

pub static INFO: Mutex<Option<Info>> = Mutex::new(None);

pub fn tick() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Run `f` with the info block (creating the mapping on first use).
pub fn with_info<R>(f: impl FnOnce(&mut HookInfo) -> R) -> Option<R> {
    let mut g = INFO.lock().ok()?;
    if g.is_none() {
        unsafe {
            let name = wide(&mapping_name(GetCurrentProcessId()));
            let map = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                std::mem::size_of::<HookInfo>() as u32,
                PCWSTR(name.as_ptr()),
            )
            .ok()?;
            let view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, 0).Value as *mut HookInfo;
            if view.is_null() {
                let _ = CloseHandle(map);
                return None;
            }
            *view = HookInfo {
                magic: HOOK_MAGIC,
                version: HOOK_VERSION,
                ..Default::default()
            };
            *g = Some(Info { _map: map, view });
        }
    }
    let info = g.as_ref()?.view;
    Some(f(unsafe { &mut *info }))
}

/// True while the capture side has read recently (else skip work).
pub fn wanted() -> bool {
    let Some((alive, iv)) = with_info(|i| unsafe {
        (
            tick().saturating_sub(std::ptr::read_volatile(&i.keepalive)) <= 3000,
            std::ptr::read_volatile(&i.min_interval_us),
        )
    }) else {
        return false;
    };
    if !alive {
        return false;
    }
    if iv > 0 {
        // limit_framerate: skip presents faster than the capture fps
        static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
        let Ok(mut l) = LAST.lock() else { return true };
        let now = std::time::Instant::now();
        if l.is_some_and(|t| now.duration_since(t).as_micros() < iv as u128 * 95 / 100) {
            return false;
        }
        *l = Some(now);
    }
    true
}

struct Data {
    map: HANDLE,
    view: *mut u8,
    size: usize,
}
unsafe impl Send for Data {}

static DATA: Mutex<Option<Data>> = Mutex::new(None);

/// Publish one BGRA frame. `row(y)` gives the source row `y` (top-down
/// already, the caller handles flipping).
pub fn write_frame(api: u32, w: u32, h: u32, row: &dyn Fn(u32) -> *const u8) {
    let pitch = w * 4;
    let size = (pitch * h) as usize;
    let Ok(mut g) = DATA.lock() else { return };
    let serial = with_info(|i| i.serial).unwrap_or(0);
    if g.as_ref().map(|d| d.size != size).unwrap_or(true) {
        if let Some(d) = g.take() {
            unsafe {
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: d.view as _ });
                let _ = CloseHandle(d.map);
            }
        }
        let serial = serial.wrapping_add(1);
        unsafe {
            let name = wide(&data_mapping_name(GetCurrentProcessId(), serial));
            let Ok(map) = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                size as u32,
                PCWSTR(name.as_ptr()),
            ) else {
                return;
            };
            let view = MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, 0).Value as *mut u8;
            if view.is_null() {
                let _ = CloseHandle(map);
                return;
            }
            *g = Some(Data { map, view, size });
        }
        with_info(|i| {
            i.kind = KIND_SHMEM;
            i.width = w;
            i.height = h;
            i.pitch = pitch;
            i.format = 87; // DXGI_FORMAT_B8G8R8A8_UNORM
            i.handle = 0;
            i.api = api;
            unsafe { std::ptr::write_volatile(&mut i.serial, serial) };
        });
    }
    let d = g.as_ref().unwrap();
    for y in 0..h {
        unsafe {
            std::ptr::copy_nonoverlapping(row(y), d.view.add((y * pitch) as usize), pitch as usize);
        }
    }
    with_info(|i| unsafe { std::ptr::write_volatile(&mut i.frame, i.frame.wrapping_add(1)) });
}
