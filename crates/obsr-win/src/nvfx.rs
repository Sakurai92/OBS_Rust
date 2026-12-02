//! NVIDIA Video Effects (plugins/nv-filters, "nv_greenscreen_filter"):
//! AI background removal with the NVIDIA Maxine Video Effects runtime
//! (installed separately by the user, like OBS: %NV_VIDEO_EFFECTS_PATH% or
//! "Program Files\NVIDIA Corporation\NVIDIA Video Effects"). The libraries
//! are loaded at run time; nothing is linked.

use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::OnceLock;

use windows::core::{Interface, HSTRING, PCSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};

type Status = i32;
type Handle = *mut c_void;
type Img = c_void;
const OK: Status = 0;
const NVCV_A: u32 = 2;
const NVCV_BGR: u32 = 5;
const NVCV_RGBA: u32 = 4;
const NVCV_U8: u32 = 1;
const NVCV_CHUNKY: u32 = 0;
const NVCV_GPU: u32 = 1;

macro_rules! api {
    ($($name:ident : fn($($a:ty),*) -> $r:ty;)*) => {
        #[allow(non_snake_case)]
        struct Api { $($name: unsafe extern "C" fn($($a),*) -> $r,)* }
        impl Api {
            unsafe fn load(mods: &[HMODULE]) -> Result<Api, String> {
                Ok(Api { $($name: {
                    let n = concat!(stringify!($name), "\0");
                    let p = mods.iter().find_map(|m| GetProcAddress(*m, PCSTR(n.as_ptr())))
                        .ok_or(concat!("NVIDIA Video Effects: ", stringify!($name), " がありません"))?;
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "C" fn($($a),*) -> $r>(p)
                },)* })
            }
        }
    };
}

api! {
    NvVFX_CreateEffect: fn(*const c_char, *mut Handle) -> Status;
    NvVFX_DestroyEffect: fn(Handle) -> Status;
    NvVFX_SetString: fn(Handle, *const c_char, *const c_char) -> Status;
    NvVFX_SetU32: fn(Handle, *const c_char, u32) -> Status;
    NvVFX_SetF32: fn(Handle, *const c_char, f32) -> Status;
    NvVFX_SetCudaStream: fn(Handle, *const c_char, *mut c_void) -> Status;
    NvVFX_SetImage: fn(Handle, *const c_char, *mut Img) -> Status;
    NvVFX_Load: fn(Handle) -> Status;
    NvVFX_Run: fn(Handle, i32) -> Status;
    NvVFX_CudaStreamCreate: fn(*mut *mut c_void) -> Status;
    NvVFX_CudaStreamDestroy: fn(*mut c_void) -> Status;
    NvCVImage_Create: fn(u32, u32, u32, u32, u32, u32, u32, *mut *mut Img) -> Status;
    NvCVImage_Destroy: fn(*mut Img) -> ();
    NvCVImage_Alloc: fn(*mut Img, u32, u32, u32, u32, u32, u32, u32) -> Status;
    NvCVImage_Transfer: fn(*const Img, *mut Img, f32, *mut c_void, *mut Img) -> Status;
    NvCVImage_MapResource: fn(*mut Img, *mut c_void) -> Status;
    NvCVImage_UnmapResource: fn(*mut Img, *mut c_void) -> Status;
    NvCVImage_InitFromD3D11Texture: fn(*mut Img, *mut c_void) -> Status;
}

fn sdk_path() -> Option<String> {
    std::env::var("NV_VIDEO_EFFECTS_PATH")
        .ok()
        .filter(|p| !p.is_empty())
        .or_else(|| {
            std::env::var("ProgramFiles")
                .ok()
                .map(|p| format!("{p}\\NVIDIA Corporation\\NVIDIA Video Effects"))
        })
}

fn api() -> Result<&'static Api, String> {
    static A: OnceLock<Result<Api, String>> = OnceLock::new();
    A.get_or_init(|| unsafe {
        let dir = sdk_path().ok_or("NVIDIA Video Effects のフォルダが見つかりません")?;
        let load = |f: &str| {
            LoadLibraryExW(
                &HSTRING::from(format!("{dir}\\{f}")),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
            .map_err(|_| {
                format!("{f} を読み込めません。NVIDIA Video Effects SDK のランタイム（RTX GPU 用）をインストールしてください")
            })
        };
        let cv = load("NVCVImage.dll")?;
        let vfx = load("NVVideoEffects.dll")?;
        Api::load(&[vfx, cv])
    })
    .as_ref()
    .map_err(|e| e.clone())
}

pub fn available() -> Result<(), String> {
    api().map(|_| ())
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn check(what: &str, st: Status) -> Result<(), String> {
    if st == OK {
        Ok(())
    } else {
        Err(format!("NVIDIA Video Effects: {what} 失敗 ({st})"))
    }
}

/// AI greenscreen: produces an alpha mask (A8 texture) for an RGBA input.
pub struct Greenscreen {
    api: &'static Api,
    handle: Handle,
    stream: *mut c_void,
    src_img: *mut Img,
    bgr: *mut Img,
    alpha: *mut Img,
    dst_img: *mut Img,
    pub width: u32,
    pub height: u32,
}

unsafe impl Send for Greenscreen {}

impl Greenscreen {
    /// `input`: RGBA8 texture (the filter's copy of the source), `mask`:
    /// A8 texture receiving the matte. mode 0 quality / 1 performance.
    pub fn new(
        input: &ID3D11Texture2D,
        mask: &ID3D11Texture2D,
        w: u32,
        h: u32,
        mode: u32,
    ) -> Result<Self, String> {
        let api = api()?;
        unsafe {
            let mut g = Greenscreen {
                api,
                handle: std::ptr::null_mut(),
                stream: std::ptr::null_mut(),
                src_img: std::ptr::null_mut(),
                bgr: std::ptr::null_mut(),
                alpha: std::ptr::null_mut(),
                dst_img: std::ptr::null_mut(),
                width: w,
                height: h,
            };
            check(
                "CreateEffect",
                (api.NvVFX_CreateEffect)(c("GreenScreen").as_ptr(), &mut g.handle),
            )?;
            check(
                "CudaStreamCreate",
                (api.NvVFX_CudaStreamCreate)(&mut g.stream),
            )?;
            let models = c(&format!("{}\\models", sdk_path().unwrap_or_default()));
            check(
                "ModelDir",
                (api.NvVFX_SetString)(g.handle, c("ModelDir").as_ptr(), models.as_ptr()),
            )?;
            check(
                "CudaStream",
                (api.NvVFX_SetCudaStream)(g.handle, c("CudaStream").as_ptr(), g.stream),
            )?;
            check(
                "Mode",
                (api.NvVFX_SetU32)(g.handle, c("Mode").as_ptr(), mode),
            )?;
            // images: D3D11 input/output wrappers + GPU BGR / A buffers for the effect
            check(
                "Create src",
                (api.NvCVImage_Create)(w, h, 6, NVCV_U8, NVCV_CHUNKY, NVCV_GPU, 1, &mut g.src_img),
            )?;
            check(
                "InitFromD3D11 src",
                (api.NvCVImage_InitFromD3D11Texture)(g.src_img, input.as_raw()),
            )?;
            check(
                "Create dst",
                (api.NvCVImage_Create)(
                    w,
                    h,
                    NVCV_A,
                    NVCV_U8,
                    NVCV_CHUNKY,
                    NVCV_GPU,
                    1,
                    &mut g.dst_img,
                ),
            )?;
            check(
                "InitFromD3D11 dst",
                (api.NvCVImage_InitFromD3D11Texture)(g.dst_img, mask.as_raw()),
            )?;
            check(
                "Create BGR",
                (api.NvCVImage_Create)(
                    w,
                    h,
                    NVCV_BGR,
                    NVCV_U8,
                    NVCV_CHUNKY,
                    NVCV_GPU,
                    1,
                    &mut g.bgr,
                ),
            )?;
            check(
                "Alloc BGR",
                (api.NvCVImage_Alloc)(g.bgr, w, h, NVCV_BGR, NVCV_U8, NVCV_CHUNKY, NVCV_GPU, 1),
            )?;
            check(
                "Create A",
                (api.NvCVImage_Create)(
                    w,
                    h,
                    NVCV_A,
                    NVCV_U8,
                    NVCV_CHUNKY,
                    NVCV_GPU,
                    1,
                    &mut g.alpha,
                ),
            )?;
            check(
                "Alloc A",
                (api.NvCVImage_Alloc)(g.alpha, w, h, NVCV_A, NVCV_U8, NVCV_CHUNKY, NVCV_GPU, 1),
            )?;
            check(
                "SetImage in",
                (api.NvVFX_SetImage)(g.handle, c("SrcImage0").as_ptr(), g.bgr),
            )?;
            check(
                "SetImage out",
                (api.NvVFX_SetImage)(g.handle, c("DstImage0").as_ptr(), g.alpha),
            )?;
            let _ = (api.NvVFX_SetU32)(g.handle, c("MaxInputWidth").as_ptr(), w);
            let _ = (api.NvVFX_SetU32)(g.handle, c("MaxInputHeight").as_ptr(), h);
            check("Load", (api.NvVFX_Load)(g.handle))?;
            Ok(g)
        }
    }

    /// One run: input texture → BGR → effect → alpha → mask texture.
    pub fn process(&mut self) -> Result<(), String> {
        let a = self.api;
        unsafe {
            check(
                "Map src",
                (a.NvCVImage_MapResource)(self.src_img, self.stream),
            )?;
            let t = (a.NvCVImage_Transfer)(
                self.src_img,
                self.bgr,
                1.0,
                self.stream,
                std::ptr::null_mut(),
            );
            let _ = (a.NvCVImage_UnmapResource)(self.src_img, self.stream);
            check("Transfer src", t)?;
            check("Run", (a.NvVFX_Run)(self.handle, 0))?;
            check(
                "Map dst",
                (a.NvCVImage_MapResource)(self.dst_img, self.stream),
            )?;
            let t = (a.NvCVImage_Transfer)(
                self.alpha,
                self.dst_img,
                1.0,
                self.stream,
                std::ptr::null_mut(),
            );
            let _ = (a.NvCVImage_UnmapResource)(self.dst_img, self.stream);
            check("Transfer mask", t)
        }
    }
}

impl Drop for Greenscreen {
    fn drop(&mut self) {
        let a = self.api;
        unsafe {
            for img in [self.src_img, self.bgr, self.alpha, self.dst_img] {
                if !img.is_null() {
                    (a.NvCVImage_Destroy)(img);
                }
            }
            if !self.handle.is_null() {
                (a.NvVFX_DestroyEffect)(self.handle);
            }
            if !self.stream.is_null() {
                (a.NvVFX_CudaStreamDestroy)(self.stream);
            }
        }
    }
}

/// "NVIDIA Blur" / "NVIDIA Background Blur" (nv_blur_filter /
/// nv_background_blur_filter): the BackgroundBlur effect, with the AI
/// greenscreen mask for background blur. Writes the blurred image (RGBA8)
/// and, for background blur, the mask (A8).
pub struct Blur {
    api: &'static Api,
    gs: Handle,
    blur: Handle,
    stream: *mut c_void,
    src_img: *mut Img,
    bgr: *mut Img,
    alpha: *mut Img,
    mask_img: *mut Img,
    blur_bgr: *mut Img,
    rgba: *mut Img,
    dst_img: *mut Img,
}

unsafe impl Send for Blur {}

impl Blur {
    pub fn new(
        input: &ID3D11Texture2D,
        output: &ID3D11Texture2D,
        mask: Option<&ID3D11Texture2D>,
        w: u32,
        h: u32,
        strength: f32,
    ) -> Result<Self, String> {
        let api = api()?;
        let null = std::ptr::null_mut();
        unsafe {
            let mut b = Blur {
                api,
                gs: null,
                blur: null,
                stream: null,
                src_img: null,
                bgr: null,
                alpha: null,
                mask_img: null,
                blur_bgr: null,
                rgba: null,
                dst_img: null,
            };
            let models = c(&format!("{}\\models", sdk_path().unwrap_or_default()));
            check(
                "CudaStreamCreate",
                (api.NvVFX_CudaStreamCreate)(&mut b.stream),
            )?;
            let gpu = |fmt: u32, out: &mut *mut Img, alloc: bool| -> Result<(), String> {
                check(
                    "Create",
                    (api.NvCVImage_Create)(w, h, fmt, NVCV_U8, NVCV_CHUNKY, NVCV_GPU, 1, out),
                )?;
                if alloc {
                    check(
                        "Alloc",
                        (api.NvCVImage_Alloc)(*out, w, h, fmt, NVCV_U8, NVCV_CHUNKY, NVCV_GPU, 1),
                    )?;
                }
                Ok(())
            };
            gpu(6, &mut b.src_img, false)?;
            check(
                "InitFromD3D11 src",
                (api.NvCVImage_InitFromD3D11Texture)(b.src_img, input.as_raw()),
            )?;
            gpu(NVCV_RGBA, &mut b.dst_img, false)?;
            check(
                "InitFromD3D11 dst",
                (api.NvCVImage_InitFromD3D11Texture)(b.dst_img, output.as_raw()),
            )?;
            gpu(NVCV_BGR, &mut b.bgr, true)?;
            gpu(NVCV_BGR, &mut b.blur_bgr, true)?;
            gpu(NVCV_RGBA, &mut b.rgba, true)?;
            if let Some(m) = mask {
                gpu(NVCV_A, &mut b.alpha, true)?;
                gpu(NVCV_A, &mut b.mask_img, false)?;
                check(
                    "InitFromD3D11 mask",
                    (api.NvCVImage_InitFromD3D11Texture)(b.mask_img, m.as_raw()),
                )?;
                check(
                    "CreateEffect GreenScreen",
                    (api.NvVFX_CreateEffect)(c("GreenScreen").as_ptr(), &mut b.gs),
                )?;
                let _ = (api.NvVFX_SetString)(b.gs, c("ModelDir").as_ptr(), models.as_ptr());
                let _ = (api.NvVFX_SetCudaStream)(b.gs, c("CudaStream").as_ptr(), b.stream);
                let _ = (api.NvVFX_SetU32)(b.gs, c("Mode").as_ptr(), 0);
                check(
                    "SetImage",
                    (api.NvVFX_SetImage)(b.gs, c("SrcImage0").as_ptr(), b.bgr),
                )?;
                check(
                    "SetImage",
                    (api.NvVFX_SetImage)(b.gs, c("DstImage0").as_ptr(), b.alpha),
                )?;
                let _ = (api.NvVFX_SetU32)(b.gs, c("MaxInputWidth").as_ptr(), w);
                let _ = (api.NvVFX_SetU32)(b.gs, c("MaxInputHeight").as_ptr(), h);
                check("Load GreenScreen", (api.NvVFX_Load)(b.gs))?;
            }
            check(
                "CreateEffect BackgroundBlur",
                (api.NvVFX_CreateEffect)(c("BackgroundBlur").as_ptr(), &mut b.blur),
            )?;
            let _ = (api.NvVFX_SetString)(b.blur, c("ModelDir").as_ptr(), models.as_ptr());
            let _ = (api.NvVFX_SetCudaStream)(b.blur, c("CudaStream").as_ptr(), b.stream);
            check(
                "SetImage",
                (api.NvVFX_SetImage)(b.blur, c("SrcImage0").as_ptr(), b.bgr),
            )?;
            check(
                "SetImage",
                (api.NvVFX_SetImage)(b.blur, c("SrcImage1").as_ptr(), b.alpha),
            )?;
            check(
                "SetImage",
                (api.NvVFX_SetImage)(b.blur, c("DstImage0").as_ptr(), b.blur_bgr),
            )?;
            let _ = (api.NvVFX_SetF32)(b.blur, c("Strength").as_ptr(), strength);
            check("Load BackgroundBlur", (api.NvVFX_Load)(b.blur))?;
            Ok(b)
        }
    }

    pub fn set_strength(&mut self, s: f32) {
        unsafe {
            let _ = (self.api.NvVFX_SetF32)(self.blur, c("Strength").as_ptr(), s);
        }
    }

    pub fn process(&mut self) -> Result<(), String> {
        let a = self.api;
        unsafe {
            check(
                "Map src",
                (a.NvCVImage_MapResource)(self.src_img, self.stream),
            )?;
            let t = (a.NvCVImage_Transfer)(
                self.src_img,
                self.bgr,
                1.0,
                self.stream,
                std::ptr::null_mut(),
            );
            let _ = (a.NvCVImage_UnmapResource)(self.src_img, self.stream);
            check("Transfer src", t)?;
            if !self.gs.is_null() {
                check("Run GreenScreen", (a.NvVFX_Run)(self.gs, 0))?;
                check(
                    "Map mask",
                    (a.NvCVImage_MapResource)(self.mask_img, self.stream),
                )?;
                let t = (a.NvCVImage_Transfer)(
                    self.alpha,
                    self.mask_img,
                    1.0,
                    self.stream,
                    std::ptr::null_mut(),
                );
                let _ = (a.NvCVImage_UnmapResource)(self.mask_img, self.stream);
                check("Transfer mask", t)?;
            }
            check("Run BackgroundBlur", (a.NvVFX_Run)(self.blur, 0))?;
            check(
                "Transfer blur",
                (a.NvCVImage_Transfer)(
                    self.blur_bgr,
                    self.rgba,
                    1.0,
                    self.stream,
                    std::ptr::null_mut(),
                ),
            )?;
            check(
                "Map dst",
                (a.NvCVImage_MapResource)(self.dst_img, self.stream),
            )?;
            let t = (a.NvCVImage_Transfer)(
                self.rgba,
                self.dst_img,
                1.0,
                self.stream,
                std::ptr::null_mut(),
            );
            let _ = (a.NvCVImage_UnmapResource)(self.dst_img, self.stream);
            check("Transfer dst", t)
        }
    }
}

impl Drop for Blur {
    fn drop(&mut self) {
        let a = self.api;
        unsafe {
            for img in [
                self.src_img,
                self.bgr,
                self.alpha,
                self.mask_img,
                self.blur_bgr,
                self.rgba,
                self.dst_img,
            ] {
                if !img.is_null() {
                    (a.NvCVImage_Destroy)(img);
                }
            }
            for h in [self.gs, self.blur] {
                if !h.is_null() {
                    (a.NvVFX_DestroyEffect)(h);
                }
            }
            if !self.stream.is_null() {
                (a.NvVFX_CudaStreamDestroy)(self.stream);
            }
        }
    }
}

#[allow(dead_code)]
fn _unused(_: &CStr) {}
