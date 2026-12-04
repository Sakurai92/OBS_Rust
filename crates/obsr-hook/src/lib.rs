//! Game capture hook: the in-process half of game capture.
//! Port (by behaviour) of plugins/win-capture/graphics-hook (dxgi-capture.cpp,
//! d3d11-capture.cpp, gl-capture.cpp, d3d9-capture.cpp): D3D11 uses a
//! shared texture ("shtex"); OpenGL and D3D9 copy pixels through shared
//! memory ("shmem").
//!
//! On load it creates a throw-away D3D11 device + swap chain, reads the
//! IDXGISwapChain vtable and redirects Present / Present1. Each Present
//! copies the back buffer into a shared texture whose handle, size and
//! format are published in the named mapping `Local\obsr_hook_<pid>`.
//! The capture side refreshes `keepalive`; when it stops doing so the hook
//! stops copying (no cost while nobody captures).

/// Layout of the shared mapping (both sides use this struct).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HookInfo {
    pub magic: u32,
    pub version: u32,
    /// legacy shared handle of the texture (D3D11_RESOURCE_MISC_SHARED)
    pub handle: u64,
    pub width: u32,
    pub height: u32,
    /// DXGI_FORMAT of the shared texture
    pub format: u32,
    pub flip: u32,
    /// incremented after every copied frame
    pub frame: u64,
    /// GetTickCount64 of the capture side's last read
    pub keepalive: u64,
    /// 0 = shared texture (`handle`), 1 = shared memory (pixels in the
    /// mapping named by `data_mapping_name(pid, serial)`, BGRA rows)
    pub kind: u32,
    pub pitch: u32,
    /// bumped whenever the data mapping is recreated (size change)
    pub serial: u32,
    /// which API is hooked: 1 d3d11/dxgi, 2 opengl, 3 d3d9, 4 d3d12
    pub api: u32,
    /// diagnostics: last hook step reached and its HRESULT
    pub step: u32,
    pub hresult: i32,
    /// game capture "limit_framerate": minimum microseconds between captured
    /// frames (0 = every present), written by the capture side
    pub min_interval_us: u32,
    pub _pad: u32,
}

pub const HOOK_MAGIC: u32 = 0x4F42_5352; // "OBSR"
pub const HOOK_VERSION: u32 = 3;
pub const KIND_SHTEX: u32 = 0;
pub const KIND_SHMEM: u32 = 1;
/// D3D12: a shared resource opened by name (`texture_name(pid, serial)`).
pub const KIND_SHTEX_NAMED: u32 = 2;

/// Name of a D3D12 shared texture (NT handles are per process, so the
/// capture side opens it by name: OpenSharedResourceByName).
pub fn texture_name(pid: u32, serial: u32) -> String {
    format!("Local\\obsr_hook_tex_{pid}_{serial}")
}

pub fn data_mapping_name(pid: u32, serial: u32) -> String {
    format!("Local\\obsr_hook_data_{pid}_{serial}")
}

pub fn mapping_name(pid: u32) -> String {
    format!("Local\\obsr_hook_{pid}")
}

#[cfg(windows)]
mod d3d12;
#[cfg(windows)]
mod d3d9;
#[cfg(windows)]
mod gl;
#[cfg(windows)]
mod hook;
#[cfg(windows)]
pub mod inject;
#[cfg(windows)]
pub mod shmem;
