//! Direct3D 9 capture (graphics-hook/d3d9-capture.cpp, shmem path):
//! IDirect3DDevice9::Present / PresentEx and IDirect3DSwapChain9::Present
//! are hooked through their vtables; the back buffer is read back with
//! GetRenderTargetData and published through shared memory.

use crate::shmem::{wanted, write_frame};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use windows::core::{w, Interface, HRESULT};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D9::*;
use windows::Win32::UI::WindowsAndMessaging::*;

static ORIG_PRESENT: AtomicUsize = AtomicUsize::new(0);
static ORIG_PRESENT_EX: AtomicUsize = AtomicUsize::new(0);
static ORIG_SC_PRESENT: AtomicUsize = AtomicUsize::new(0);

struct Surfaces {
    key: (u32, u32, i32),
    rt: Option<IDirect3DSurface9>,
    sys: IDirect3DSurface9,
}
unsafe impl Send for Surfaces {}
static SURF: Mutex<Option<Surfaces>> = Mutex::new(None);

unsafe fn capture_surface(dev: &IDirect3DDevice9, bb: &IDirect3DSurface9) {
    if !wanted() {
        return;
    }
    let mut d = D3DSURFACE_DESC::default();
    if bb.GetDesc(&mut d).is_err() {
        return;
    }
    if d.Format != D3DFMT_X8R8G8B8 && d.Format != D3DFMT_A8R8G8B8 {
        return; // only 32-bit BGRA back buffers
    }
    let Ok(mut g) = SURF.lock() else { return };
    let key = (
        d.Width,
        d.Height,
        d.Format.0 as i32 | ((d.MultiSampleType.0 as i32) << 16),
    );
    if g.as_ref().map(|s| s.key != key).unwrap_or(true) {
        *g = None;
        let mut sys = None;
        if dev
            .CreateOffscreenPlainSurface(
                d.Width,
                d.Height,
                d.Format,
                D3DPOOL_SYSTEMMEM,
                &mut sys,
                std::ptr::null_mut(),
            )
            .is_err()
        {
            return;
        }
        let mut rt = None;
        if d.MultiSampleType != D3DMULTISAMPLE_NONE {
            if dev
                .CreateRenderTarget(
                    d.Width,
                    d.Height,
                    d.Format,
                    D3DMULTISAMPLE_NONE,
                    0,
                    FALSE,
                    &mut rt,
                    std::ptr::null_mut(),
                )
                .is_err()
            {
                return;
            }
        }
        let Some(sys) = sys else { return };
        *g = Some(Surfaces { key, rt, sys });
    }
    let s = g.as_ref().unwrap();
    let src = match &s.rt {
        Some(rt) => {
            if dev
                .StretchRect(bb, std::ptr::null(), rt, std::ptr::null(), D3DTEXF_NONE)
                .is_err()
            {
                return;
            }
            rt.clone()
        }
        None => bb.clone(),
    };
    if dev.GetRenderTargetData(&src, &s.sys).is_err() {
        return;
    }
    let mut lr = D3DLOCKED_RECT::default();
    if s.sys
        .LockRect(&mut lr, std::ptr::null(), D3DLOCK_READONLY as u32)
        .is_err()
    {
        return;
    }
    let base = lr.pBits as *const u8;
    let pitch = lr.Pitch as usize;
    write_frame(3, d.Width, d.Height, &|y| base.add(y as usize * pitch));
    let _ = s.sys.UnlockRect();
}

unsafe fn capture_device(dev: *mut c_void) {
    let Some(dev) = IDirect3DDevice9::from_raw_borrowed(&dev) else {
        return;
    };
    if let Ok(bb) = dev.GetBackBuffer(0, 0, D3DBACKBUFFER_TYPE_MONO) {
        capture_surface(dev, &bb);
    }
}

type PresentFn = unsafe extern "system" fn(
    *mut c_void,
    *const RECT,
    *const RECT,
    HWND,
    *const c_void,
) -> HRESULT;
type PresentExFn = unsafe extern "system" fn(
    *mut c_void,
    *const RECT,
    *const RECT,
    HWND,
    *const c_void,
    u32,
) -> HRESULT;
type ScPresentFn = unsafe extern "system" fn(
    *mut c_void,
    *const RECT,
    *const RECT,
    HWND,
    *const c_void,
    u32,
) -> HRESULT;

unsafe extern "system" fn present_hook(
    this: *mut c_void,
    a: *const RECT,
    b: *const RECT,
    w: HWND,
    r: *const c_void,
) -> HRESULT {
    capture_device(this);
    let f: PresentFn = std::mem::transmute(ORIG_PRESENT.load(Ordering::Acquire));
    f(this, a, b, w, r)
}

unsafe extern "system" fn present_ex_hook(
    this: *mut c_void,
    a: *const RECT,
    b: *const RECT,
    w: HWND,
    r: *const c_void,
    fl: u32,
) -> HRESULT {
    capture_device(this);
    let f: PresentExFn = std::mem::transmute(ORIG_PRESENT_EX.load(Ordering::Acquire));
    f(this, a, b, w, r, fl)
}

unsafe extern "system" fn sc_present_hook(
    this: *mut c_void,
    a: *const RECT,
    b: *const RECT,
    w: HWND,
    r: *const c_void,
    fl: u32,
) -> HRESULT {
    if let Some(sc) = IDirect3DSwapChain9::from_raw_borrowed(&this) {
        if let (Ok(dev), Ok(bb)) = (sc.GetDevice(), sc.GetBackBuffer(0, D3DBACKBUFFER_TYPE_MONO)) {
            capture_surface(&dev, &bb);
        }
    }
    let f: ScPresentFn = std::mem::transmute(ORIG_SC_PRESENT.load(Ordering::Acquire));
    f(this, a, b, w, r, fl)
}

/// Hook when d3d9 is loaded in this process.
pub unsafe fn install() -> bool {
    if windows::Win32::System::LibraryLoader::GetModuleHandleW(w!("d3d9.dll")).is_err() {
        return false;
    }
    let Ok(hwnd) = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("STATIC"),
        w!("obsr_hook_d3d9"),
        WS_POPUP,
        0,
        0,
        2,
        2,
        None,
        None,
        None,
        None,
    ) else {
        return false;
    };
    let mut pp = D3DPRESENT_PARAMETERS {
        BackBufferWidth: 2,
        BackBufferHeight: 2,
        BackBufferFormat: D3DFMT_X8R8G8B8,
        BackBufferCount: 1,
        SwapEffect: D3DSWAPEFFECT_DISCARD,
        hDeviceWindow: hwnd,
        Windowed: TRUE,
        ..Default::default()
    };
    let mut ok = false;
    let flags = (D3DCREATE_SOFTWARE_VERTEXPROCESSING | D3DCREATE_NOWINDOWCHANGES) as u32;
    if let Ok(d3d) = Direct3DCreate9Ex(D3D_SDK_VERSION) {
        for ty in [D3DDEVTYPE_HAL, D3DDEVTYPE_NULLREF] {
            let mut dev: Option<IDirect3DDevice9Ex> = None;
            if d3d
                .CreateDeviceEx(
                    D3DADAPTER_DEFAULT,
                    ty,
                    hwnd,
                    flags,
                    &mut pp,
                    std::ptr::null_mut(),
                    &mut dev,
                )
                .is_ok()
            {
                if let Some(dev) = dev {
                    let vt = *(dev.as_raw() as *const *mut usize);
                    crate::hook::patch(
                        vt.add(17),
                        present_hook as *const () as usize,
                        &ORIG_PRESENT,
                    );
                    crate::hook::patch(
                        vt.add(121),
                        present_ex_hook as *const () as usize,
                        &ORIG_PRESENT_EX,
                    );
                    if let Ok(sc) = dev.GetSwapChain(0) {
                        let vt = *(sc.as_raw() as *const *mut usize);
                        crate::hook::patch(
                            vt.add(3),
                            sc_present_hook as *const () as usize,
                            &ORIG_SC_PRESENT,
                        );
                    }
                    ok = true;
                }
                break;
            }
        }
    }
    let _ = DestroyWindow(hwnd);
    ok
}
