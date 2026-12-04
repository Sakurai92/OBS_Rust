//! D3D12 capture (graphics-hook d3d12-capture.cpp, by behaviour): the swap
//! chain's device is the app's direct command queue, so the back buffer is
//! copied on that same queue (ordered after the app's rendering) into a
//! shared committed resource. The capture side opens it by name.

use crate::{texture_name, KIND_SHTEX_NAMED};
use std::sync::Mutex;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcessId, WaitForSingleObject};

struct State {
    key: (usize, u64, u32, i32),
    queue: ID3D12CommandQueue,
    alloc: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    fence_val: u64,
    event: HANDLE,
    tex: ID3D12Resource,
    handle: HANDLE,
}
unsafe impl Send for State {}

impl Drop for State {
    fn drop(&mut self) {
        unsafe {
            if self.fence.GetCompletedValue() < self.fence_val
                && self
                    .fence
                    .SetEventOnCompletion(self.fence_val, self.event)
                    .is_ok()
            {
                WaitForSingleObject(self.event, 500);
            }
            let _ = CloseHandle(self.handle);
            let _ = CloseHandle(self.event);
        }
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static SERIAL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn transition(
    res: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // borrowed, not AddRef'd (never dropped)
                pResource: unsafe { std::mem::transmute_copy(res) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

unsafe fn setup(
    queue: &ID3D12CommandQueue,
    bb: &D3D12_RESOURCE_DESC,
    key: (usize, u64, u32, i32),
) -> windows::core::Result<State> {
    let mut dev: Option<ID3D12Device> = None;
    queue.GetDevice(&mut dev)?;
    let dev = dev.unwrap();
    let ty = queue.GetDesc().Type;
    let alloc: ID3D12CommandAllocator = dev.CreateCommandAllocator(ty)?;
    let list: ID3D12GraphicsCommandList = dev.CreateCommandList(0, ty, &alloc, None)?;
    list.Close()?;
    let fence: ID3D12Fence = dev.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
    let event = CreateEventW(None, false, false, None)?;
    let props = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: bb.Width,
        Height: bb.Height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: bb.Format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        // D3D11 can only open shared D3D12 textures that allow these
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
            | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
        ..Default::default()
    };
    let mut tex: Option<ID3D12Resource> = None;
    dev.CreateCommittedResource(
        &props,
        D3D12_HEAP_FLAG_SHARED,
        &desc,
        D3D12_RESOURCE_STATE_COMMON,
        None,
        &mut tex,
    )?;
    let tex = tex.unwrap();
    let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let name: Vec<u16> = texture_name(GetCurrentProcessId(), serial)
        .encode_utf16()
        .chain([0])
        .collect();
    let handle = dev.CreateSharedHandle(&tex, None, GENERIC_ALL.0, PCWSTR(name.as_ptr()))?;
    crate::shmem::with_info(|info| {
        info.kind = KIND_SHTEX_NAMED;
        info.api = 4;
        info.handle = 0;
        info.serial = serial;
        info.width = bb.Width as u32;
        info.height = bb.Height;
        info.format = bb.Format.0 as u32;
    });
    Ok(State {
        key,
        queue: queue.clone(),
        alloc,
        list,
        fence,
        fence_val: 0,
        event,
        tex,
        handle,
    })
}

unsafe fn copy(st: &mut State, bb: &ID3D12Resource) -> windows::core::Result<()> {
    // the previous copy must be done before the allocator is reused
    if st.fence.GetCompletedValue() < st.fence_val {
        st.fence.SetEventOnCompletion(st.fence_val, st.event)?;
        WaitForSingleObject(st.event, 100);
    }
    st.alloc.Reset()?;
    st.list.Reset(&st.alloc, None)?;
    st.list.ResourceBarrier(&[
        transition(
            bb,
            D3D12_RESOURCE_STATE_PRESENT,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        ),
        transition(
            &st.tex,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_COPY_DEST,
        ),
    ]);
    st.list.CopyResource(&st.tex, bb);
    st.list.ResourceBarrier(&[
        transition(
            bb,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_PRESENT,
        ),
        transition(
            &st.tex,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_COMMON,
        ),
    ]);
    st.list.Close()?;
    st.queue.ExecuteCommandLists(&[Some(st.list.cast()?)]);
    st.fence_val += 1;
    st.queue.Signal(&st.fence, st.fence_val)?;
    Ok(())
}

/// Called from the DXGI Present hook for swap chains without a D3D11 device.
fn diag(step: u32, hr: windows::core::HRESULT) {
    crate::shmem::with_info(|i| {
        i.step = step;
        i.hresult = hr.0;
    });
}

type ExecFn = unsafe extern "system" fn(*mut std::ffi::c_void, u32, *const *mut std::ffi::c_void);
static ORIG_EXEC: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct Queues(Vec<ID3D12CommandQueue>);
unsafe impl Send for Queues {}
/// Direct queues the app has submitted to (graphics-hook hooks
/// ExecuteCommandLists for the same reason: a swap chain doesn't expose
/// its queue).
static QUEUES: Mutex<Queues> = Mutex::new(Queues(Vec::new()));

unsafe extern "system" fn exec_hook(
    this: *mut std::ffi::c_void,
    n: u32,
    lists: *const *mut std::ffi::c_void,
) {
    if let Some(q) = ID3D12CommandQueue::from_raw_borrowed(&this) {
        if q.GetDesc().Type == D3D12_COMMAND_LIST_TYPE_DIRECT {
            if let Ok(mut g) = QUEUES.lock() {
                if !g.0.iter().any(|x| x.as_raw() == this) {
                    if g.0.len() >= 8 {
                        g.0.remove(0);
                    }
                    g.0.push(q.clone());
                }
            }
        }
    }
    let orig: ExecFn = std::mem::transmute(ORIG_EXEC.load(std::sync::atomic::Ordering::Acquire));
    orig(this, n, lists)
}

/// Hook ID3D12CommandQueue::ExecuteCommandLists (vtable slot 10) through
/// a throw-away device and queue.
pub unsafe fn install() {
    let mut dev: Option<ID3D12Device> = None;
    if D3D12CreateDevice(
        None,
        windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0,
        &mut dev,
    )
    .is_err()
    {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory4>() else {
            return;
        };
        let Ok(warp) = f.EnumWarpAdapter::<IDXGIAdapter>() else {
            return;
        };
        if D3D12CreateDevice(
            &warp,
            windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0,
            &mut dev,
        )
        .is_err()
        {
            return;
        }
    }
    let Some(dev) = dev else { return };
    let Ok(q) = dev.CreateCommandQueue::<ID3D12CommandQueue>(&D3D12_COMMAND_QUEUE_DESC {
        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
        ..Default::default()
    }) else {
        return;
    };
    let vtbl = *(q.as_raw() as *const *mut usize);
    crate::hook::patch(vtbl.add(10), exec_hook as *const () as usize, &ORIG_EXEC);
}

pub unsafe fn capture(sc: &IDXGISwapChain) {
    diag(10, windows::core::HRESULT(0));
    let dev = match sc.GetDevice::<ID3D12Device>() {
        Ok(d) => d,
        Err(e) => return diag(11, e.code()),
    };
    let queue = {
        let Ok(g) = QUEUES.lock() else { return };
        g.0.iter()
            .rev()
            .find(|q| {
                let mut d: Option<ID3D12Device> = None;
                q.GetDevice(&mut d).is_ok() && d.as_ref() == Some(&dev)
            })
            .cloned()
    };
    let Some(queue) = queue else {
        return diag(14, windows::core::HRESULT(0));
    };
    let Ok(sc3) = sc.cast::<IDXGISwapChain3>() else {
        return;
    };
    let idx = sc3.GetCurrentBackBufferIndex();
    let Ok(bb) = sc.GetBuffer::<ID3D12Resource>(idx) else {
        return;
    };
    let d = bb.GetDesc();
    if d.SampleDesc.Count > 1 {
        return; // flip model back buffers are never multisampled
    }
    let key = (sc.as_raw() as usize, d.Width, d.Height, d.Format.0);
    let Ok(mut g) = STATE.lock() else { return };
    if g.as_ref()
        .map(|s| s.key != key || s.queue != queue)
        .unwrap_or(true)
    {
        *g = None;
        match setup(&queue, &d, key) {
            Ok(s) => *g = Some(s),
            Err(e) => return diag(12, e.code()),
        }
    }
    let st = g.as_mut().unwrap();
    if let Err(e) = copy(st, &bb) {
        diag(13, e.code());
    } else {
        crate::shmem::with_info(|info| {
            std::ptr::write_volatile(&mut info.frame, info.frame.wrapping_add(1))
        });
    }
}
