//! Game capture hook: the in-process half of game capture.
//! Port (by behaviour) of plugins/win-capture/graphics-hook (dxgi-capture.cpp,
//! d3d11-capture.cpp) for the D3D11 path, with shared-texture ("shtex")
//! capture only.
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
}

pub const HOOK_MAGIC: u32 = 0x4F42_5352; // "OBSR"
pub const HOOK_VERSION: u32 = 1;

pub fn mapping_name(pid: u32) -> String {
    format!("Local\\obsr_hook_{pid}")
}

#[cfg(windows)]
mod hook;
