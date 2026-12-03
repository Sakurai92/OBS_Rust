use crate::{mapping_name, HookInfo, HOOK_MAGIC, HOOK_VERSION};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use windows::core::{w, Interface, HRESULT, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::*;

type PresentFn = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;
type Present1Fn = unsafe extern "system" fn(*mut c_void, u32, u32, *const c_void) -> HRESULT;

static ORIG_PRESENT: AtomicUsize = AtomicUsize::new(0);
static ORIG_PRESENT1: AtomicUsize = AtomicUsize::new(0);

struct State {
    _map: HANDLE,
    view: *mut HookInfo,
    tex: Option<ID3D11Texture2D>,
    key: (usize, u32, u32, i32),
}
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn tick() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
}

/// Typeless-compatible format for a back buffer: shared textures can't be
/// sRGB-only in every driver, so keep the exact format (CopyResource needs it).
fn shared_format(f: DXGI_FORMAT) -> DXGI_FORMAT {
    f
}

unsafe fn capture(swap: *mut c_void) {
    let Some(sc) = IDXGISwapChain::from_raw_borrowed(&swap) else {
        return;
    };
    let mut guard = match STATE.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let st = guard.get_or_insert_with(|| {
        let name: Vec<u16> = mapping_name(GetCurrentProcessId())
            .encode_utf16()
            .chain([0])
            .collect();
        let map = CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            None,
            PAGE_READWRITE,
            0,
            std::mem::size_of::<HookInfo>() as u32,
            PCWSTR(name.as_ptr()),
        )
        .unwrap_or_default();
        let view = if map.is_invalid() {
            std::ptr::null_mut()
        } else {
            MapViewOfFile(map, FILE_MAP_ALL_ACCESS, 0, 0, 0).Value as *mut HookInfo
        };
        if !view.is_null() {
            *view = HookInfo {
                magic: HOOK_MAGIC,
                version: HOOK_VERSION,
                ..Default::default()
            };
        }
        State {
            _map: map,
            view,
            tex: None,
            key: (0, 0, 0, 0),
        }
    });
    if st.view.is_null() {
        return;
    }
    let info = &mut *st.view;
    // nobody reading: skip the copy
    if tick().saturating_sub(std::ptr::read_volatile(&info.keepalive)) > 3000 {
        return;
    }
    let Ok(dev) = sc.GetDevice::<ID3D11Device>() else {
        return;
    }; // not D3D11 (D3D12 etc.)
    let Ok(bb) = sc.GetBuffer::<ID3D11Texture2D>(0) else {
        return;
    };
    let mut d = D3D11_TEXTURE2D_DESC::default();
    bb.GetDesc(&mut d);
    let key = (swap as usize, d.Width, d.Height, d.Format.0);
    if st.key != key || st.tex.is_none() {
        st.tex = None;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: d.Width,
            Height: d.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: shared_format(d.Format),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
        };
        let mut t = None;
        if dev.CreateTexture2D(&desc, None, Some(&mut t)).is_err() {
            return;
        }
        let Some(t) = t else { return };
        let Ok(res) = t.cast::<IDXGIResource>() else {
            return;
        };
        let Ok(h) = res.GetSharedHandle() else { return };
        info.handle = h.0 as u64;
        info.width = d.Width;
        info.height = d.Height;
        info.format = d.Format.0 as u32;
        st.tex = Some(t);
        st.key = key;
    }
    let Some(tex) = &st.tex else { return };
    let Ok(ctx) = dev.GetImmediateContext() else {
        return;
    };
    if d.SampleDesc.Count > 1 {
        ctx.ResolveSubresource(tex, 0, &bb, 0, d.Format);
    } else {
        ctx.CopyResource(tex, &bb);
    }
    ctx.Flush();
    std::ptr::write_volatile(&mut info.frame, info.frame.wrapping_add(1));
}

unsafe extern "system" fn present_hook(this: *mut c_void, sync: u32, flags: u32) -> HRESULT {
    // DXGI_PRESENT_TEST frames are not real presents
    if flags & 1 == 0 {
        capture(this);
    }
    let orig: PresentFn = std::mem::transmute(ORIG_PRESENT.load(Ordering::Acquire));
    orig(this, sync, flags)
}

unsafe extern "system" fn present1_hook(
    this: *mut c_void,
    sync: u32,
    flags: u32,
    params: *const c_void,
) -> HRESULT {
    if flags & 1 == 0 {
        capture(this);
    }
    let orig: Present1Fn = std::mem::transmute(ORIG_PRESENT1.load(Ordering::Acquire));
    orig(this, sync, flags, params)
}

unsafe fn patch(slot: *mut usize, new: usize, orig: &AtomicUsize) {
    let cur = *slot;
    if cur == new {
        return; // already hooked
    }
    let mut old = PAGE_PROTECTION_FLAGS(0);
    if VirtualProtect(
        slot as _,
        std::mem::size_of::<usize>(),
        PAGE_EXECUTE_READWRITE,
        &mut old,
    )
    .is_ok()
    {
        orig.store(cur, Ordering::Release);
        *slot = new;
        let _ = VirtualProtect(slot as _, std::mem::size_of::<usize>(), old, &mut old);
    }
}

/// Create a dummy swap chain and hook its (shared) vtable.
unsafe fn install() -> windows::core::Result<()> {
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("STATIC"),
        w!("obsr_hook_dummy"),
        WS_POPUP,
        0,
        0,
        2,
        2,
        None,
        None,
        None,
        None,
    )?;
    let desc = DXGI_SWAP_CHAIN_DESC {
        BufferDesc: DXGI_MODE_DESC {
            Width: 2,
            Height: 2,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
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
    let mut sc = None;
    let mut dev = None;
    let mut ok = false;
    for drv in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        if D3D11CreateDeviceAndSwapChain(
            None,
            drv,
            None,
            D3D11_CREATE_DEVICE_FLAG(0),
            None,
            D3D11_SDK_VERSION,
            Some(&desc),
            Some(&mut sc),
            Some(&mut dev),
            None,
            None,
        )
        .is_ok()
        {
            ok = true;
            break;
        }
    }
    if ok {
        if let Some(sc) = &sc {
            let vtbl = *(sc.as_raw() as *const *mut usize);
            patch(
                vtbl.add(8),
                present_hook as *const () as usize,
                &ORIG_PRESENT,
            );
            if let Ok(sc1) = sc.cast::<IDXGISwapChain1>() {
                let vtbl1 = *(sc1.as_raw() as *const *mut usize);
                patch(
                    vtbl1.add(22),
                    present1_hook as *const () as usize,
                    &ORIG_PRESENT1,
                );
            }
        }
    }
    drop(sc);
    drop(dev);
    let _ = DestroyWindow(hwnd);
    Ok(())
}

#[no_mangle]
#[allow(non_snake_case)]
pub unsafe extern "system" fn DllMain(_inst: HINSTANCE, reason: u32, _: *mut c_void) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        // nothing heavy under the loader lock: hook from a new thread
        std::thread::spawn(|| unsafe {
            let _ = install();
        });
    }
    TRUE
}

/// Exported so the capture side (and tests) can hook the current process
/// without DLL injection.
#[no_mangle]
pub unsafe extern "C" fn obsr_hook_install() -> i32 {
    install().is_ok() as i32
}
