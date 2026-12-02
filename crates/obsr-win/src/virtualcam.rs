//! Virtual camera: port of plugins/win-dshow/virtualcam.c +
//! shared-memory-queue.c (writer side). Frames go to the
//! "OBSVirtualCamVideo" shared memory queue that OBS' DirectShow virtual
//! camera ("OBS Virtual Camera", registered when OBS Studio is installed)
//! reads, so Zoom / Discord / Teams see OBS_Rust's output.

use std::sync::atomic::{AtomicU32, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::*;

const STATE_STARTING: u32 = 1;
const STATE_READY: u32 = 2;
const STATE_STOPPING: u32 = 3;
const FRAME_HEADER_SIZE: usize = 32;
const NAME: PCWSTR = w!("OBSVirtualCamVideo");

#[repr(C)]
struct QueueHeader {
    write_idx: AtomicU32,
    read_idx: AtomicU32,
    state: AtomicU32,
    offsets: [u32; 3],
    kind: u32,
    cx: u32,
    cy: u32,
    interval: u64,
    reserved: [u32; 8],
}

fn align32(v: usize) -> usize {
    (v + 31) & !31
}

pub struct VirtualCam {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    offsets: [usize; 3],
    cy: u32,
}

unsafe impl Send for VirtualCam {}

/// Is OBS' virtual camera driver registered? (CLSID of "OBS Virtual Camera")
pub fn driver_installed() -> bool {
    use windows::Win32::System::Registry::*;
    let key = w!("CLSID\\{A3FCE0F5-3493-419F-958A-ABA1250EC20B}");
    let mut hk = HKEY::default();
    unsafe {
        let ok = RegOpenKeyExW(HKEY_CLASSES_ROOT, key, 0, KEY_READ, &mut hk).is_ok();
        if ok {
            let _ = RegCloseKey(hk);
        }
        ok
    }
}

impl VirtualCam {
    /// `interval` = frame duration in 100 ns units (fps_den * 1e7 / fps_num).
    pub fn create(cx: u32, cy: u32, interval: u64) -> Result<Self, String> {
        let frame = (cx * cy * 3 / 2) as usize;
        let mut size = align32(std::mem::size_of::<QueueHeader>());
        let mut offsets = [0usize; 3];
        for o in offsets.iter_mut() {
            *o = size;
            size = align32(size + frame + FRAME_HEADER_SIZE);
        }
        unsafe {
            // fail if already in use (OBS itself running its virtual camera)
            if let Ok(h) = OpenFileMappingW(FILE_MAP_READ.0, false, NAME) {
                let _ = CloseHandle(h);
                return Err("仮想カメラは別のアプリ（OBS Studio など）が使用中です".into());
            }
            let handle = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                size as u32,
                NAME,
            )
            .map_err(|e| e.to_string())?;
            let view = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, 0);
            if view.Value.is_null() {
                let _ = CloseHandle(handle);
                return Err("共有メモリを確保できません".into());
            }
            let hdr = view.Value as *mut QueueHeader;
            std::ptr::write(
                hdr,
                QueueHeader {
                    write_idx: AtomicU32::new(0),
                    read_idx: AtomicU32::new(0),
                    state: AtomicU32::new(STATE_STARTING),
                    offsets: [offsets[0] as u32, offsets[1] as u32, offsets[2] as u32],
                    kind: 0,
                    cx,
                    cy,
                    interval,
                    reserved: [0; 8],
                },
            );
            Ok(Self {
                handle,
                view,
                offsets,
                cy,
            })
        }
    }

    fn header(&self) -> &QueueHeader {
        unsafe { &*(self.view.Value as *const QueueHeader) }
    }

    /// video_queue_write: NV12 planes (tightly packed, linesize = width).
    pub fn write(&self, y: &[u8], uv: &[u8], linesize: u32, timestamp: u64) {
        let h = self.header();
        let inc = h.write_idx.fetch_add(1, Ordering::SeqCst) + 1;
        let idx = (inc % 3) as usize;
        let size = (linesize * self.cy) as usize;
        unsafe {
            let base = (self.view.Value as *mut u8).add(self.offsets[idx]);
            *(base as *mut u64) = timestamp;
            let dst = base.add(FRAME_HEADER_SIZE);
            std::ptr::copy_nonoverlapping(y.as_ptr(), dst, size.min(y.len()));
            std::ptr::copy_nonoverlapping(uv.as_ptr(), dst.add(size), (size / 2).min(uv.len()));
        }
        h.read_idx.store(inc, Ordering::SeqCst);
        h.state.store(STATE_READY, Ordering::SeqCst);
    }
}

impl Drop for VirtualCam {
    fn drop(&mut self) {
        self.header().state.store(STATE_STOPPING, Ordering::SeqCst);
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.handle);
        }
    }
}
