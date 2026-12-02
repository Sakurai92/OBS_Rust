//! D3D11 device helpers (subset of libobs-d3d11/d3d11-subsystem.cpp).

use windows::core::{Interface, Result, PCSTR};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;

#[derive(Clone)]
pub struct Device {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    /// WinRT wrapper needed by Windows.Graphics.Capture.
    pub winrt: IDirect3DDevice,
}

/// Settings → Advanced → Video adapter ([Video] AdapterIdx), used by `Device::new`.
pub static ADAPTER_IDX: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Names of the DXGI adapters (OBS' adapter list).
pub fn adapters() -> Vec<String> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    let mut out = Vec::new();
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return out;
        };
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            if let Ok(d) = a.GetDesc1() {
                // skip the software rasterizer (DXGI_ADAPTER_FLAG_SOFTWARE)
                if d.Flags & 2 == 0 {
                    let n = d.Description.iter().position(|c| *c == 0).unwrap_or(128);
                    out.push(String::from_utf16_lossy(&d.Description[..n]));
                }
            }
            i += 1;
        }
    }
    out
}

fn selected_adapter() -> Option<windows::Win32::Graphics::Dxgi::IDXGIAdapter> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    let idx = ADAPTER_IDX.load(std::sync::atomic::Ordering::Relaxed);
    if idx == 0 {
        return None;
    }
    unsafe {
        let f = CreateDXGIFactory1::<IDXGIFactory1>().ok()?;
        f.EnumAdapters1(idx).ok()?.cast().ok()
    }
}

impl Device {
    pub fn new() -> Result<Self> {
        let mut device = None;
        let mut context = None;
        let adapter = selected_adapter();
        unsafe {
            D3D11CreateDevice(
                adapter.as_ref(),
                if adapter.is_some() {
                    windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN
                } else {
                    D3D_DRIVER_TYPE_HARDWARE
                },
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let device = device.unwrap();
        let context = context.unwrap();
        // The capture callbacks run on other threads; protect the immediate context.
        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }
        let dxgi: IDXGIDevice = device.cast()?;
        let winrt: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        Ok(Self {
            device,
            context,
            winrt,
        })
    }

    pub fn texture(
        &self,
        w: u32,
        h: u32,
        format: DXGI_FORMAT,
        bind: D3D11_BIND_FLAG,
    ) -> Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w.max(1),
            Height: h.max(1),
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut t = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut t))? };
        Ok(t.unwrap())
    }

    pub fn staging(&self, w: u32, h: u32, format: DXGI_FORMAT) -> Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w.max(1),
            Height: h.max(1),
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut t = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut t))? };
        Ok(t.unwrap())
    }

    pub fn rtv(&self, t: &ID3D11Texture2D) -> Result<ID3D11RenderTargetView> {
        let mut v = None;
        unsafe { self.device.CreateRenderTargetView(t, None, Some(&mut v))? };
        Ok(v.unwrap())
    }

    pub fn srv(&self, t: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
        let mut v = None;
        unsafe {
            self.device
                .CreateShaderResourceView(t, None, Some(&mut v))?
        };
        Ok(v.unwrap())
    }
}

pub fn texture_size(t: &ID3D11Texture2D) -> (u32, u32, DXGI_FORMAT) {
    let mut d = D3D11_TEXTURE2D_DESC::default();
    unsafe { t.GetDesc(&mut d) };
    (d.Width, d.Height, d.Format)
}

/// Compile HLSL with d3dcompiler_47 (ships with Windows 10/11).
pub fn compile(src: &str, entry: &str, target: &str) -> Result<Vec<u8>> {
    let entry = std::ffi::CString::new(entry).unwrap();
    let target = std::ffi::CString::new(target).unwrap();
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let r = unsafe {
        D3DCompile(
            src.as_ptr() as _,
            src.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry.as_ptr() as _),
            PCSTR(target.as_ptr() as _),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = r {
        if let Some(err) = errors {
            let msg = unsafe {
                std::slice::from_raw_parts(err.GetBufferPointer() as *const u8, err.GetBufferSize())
            };
            let text = String::from_utf8_lossy(msg).to_string();
            log::error!("HLSL compile error ({entry:?}): {text}");
            return Err(windows::core::Error::new(
                e.code(),
                format!("HLSL {entry:?}: {text}"),
            ));
        }
        return Err(e);
    }
    let code = code.unwrap();
    Ok(unsafe {
        std::slice::from_raw_parts(code.GetBufferPointer() as *const u8, code.GetBufferSize())
    }
    .to_vec())
}
