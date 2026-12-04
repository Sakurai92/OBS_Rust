//! OpenGL capture (graphics-hook/gl-capture.cpp, shmem path): SwapBuffers
//! in gdi32 is detoured; before the swap the back buffer is read with
//! glReadPixels (BGRA) and published through shared memory.

use crate::shmem::{wanted, write_frame};
use retour::GenericDetour;
use std::ffi::c_void;
use std::sync::OnceLock;
use windows::core::{s, w};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{WindowFromDC, HDC};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

type SwapFn = extern "system" fn(HDC) -> BOOL;

struct Gl {
    read_pixels: unsafe extern "system" fn(i32, i32, i32, i32, u32, u32, *mut c_void),
    read_buffer: unsafe extern "system" fn(u32),
    get_integerv: unsafe extern "system" fn(u32, *mut i32),
    pixel_storei: unsafe extern "system" fn(u32, i32),
    get_current_context: unsafe extern "system" fn() -> *mut c_void,
    get_proc: unsafe extern "system" fn(*const u8) -> *mut c_void,
}

static HOOK: OnceLock<GenericDetour<SwapFn>> = OnceLock::new();
static GL: OnceLock<Gl> = OnceLock::new();
static BUF: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());

const GL_BACK: u32 = 0x0405;
const GL_READ_BUFFER: u32 = 0x0C02;
const GL_PACK_ALIGNMENT: u32 = 0x0D05;
const GL_PACK_ROW_LENGTH: u32 = 0x0D02;
const GL_BGRA: u32 = 0x80E1;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_PIXEL_PACK_BUFFER: u32 = 0x88EB;
const GL_PIXEL_PACK_BUFFER_BINDING: u32 = 0x88ED;
const GL_READ_FRAMEBUFFER: u32 = 0x8CA8;
const GL_READ_FRAMEBUFFER_BINDING: u32 = 0x8CAA;

unsafe fn capture(hdc: HDC) {
    let Some(gl) = GL.get() else { return };
    if (gl.get_current_context)().is_null() || !wanted() {
        return;
    }
    let hwnd = WindowFromDC(hdc);
    let mut rc = RECT::default();
    if GetClientRect(hwnd, &mut rc).is_err() {
        return;
    }
    let (w, h) = ((rc.right - rc.left) as u32, (rc.bottom - rc.top) as u32);
    if w == 0 || h == 0 {
        return;
    }
    // GL 1.5+/3.0 state that would redirect glReadPixels
    type BindBuffer = unsafe extern "system" fn(u32, u32);
    let bind_buffer: Option<BindBuffer> =
        std::mem::transmute((gl.get_proc)(b"glBindBuffer\0".as_ptr()));
    let bind_fb: Option<BindBuffer> =
        std::mem::transmute((gl.get_proc)(b"glBindFramebuffer\0".as_ptr()));
    let (mut old_read, mut old_pbo, mut old_fb, mut old_align, mut old_row) = (0, 0, 0, 0, 0);
    (gl.get_integerv)(GL_READ_BUFFER, &mut old_read);
    (gl.get_integerv)(GL_PACK_ALIGNMENT, &mut old_align);
    (gl.get_integerv)(GL_PACK_ROW_LENGTH, &mut old_row);
    if let Some(b) = bind_buffer {
        (gl.get_integerv)(GL_PIXEL_PACK_BUFFER_BINDING, &mut old_pbo);
        b(GL_PIXEL_PACK_BUFFER, 0);
    }
    if let Some(b) = bind_fb {
        (gl.get_integerv)(GL_READ_FRAMEBUFFER_BINDING, &mut old_fb);
        b(GL_READ_FRAMEBUFFER, 0);
    }
    (gl.read_buffer)(GL_BACK);
    (gl.pixel_storei)(GL_PACK_ALIGNMENT, 4);
    (gl.pixel_storei)(GL_PACK_ROW_LENGTH, 0);
    let Ok(mut buf) = BUF.lock() else { return };
    buf.resize((w * h * 4) as usize, 0);
    (gl.read_pixels)(
        0,
        0,
        w as i32,
        h as i32,
        GL_BGRA,
        GL_UNSIGNED_BYTE,
        buf.as_mut_ptr() as _,
    );
    (gl.read_buffer)(old_read as u32);
    (gl.pixel_storei)(GL_PACK_ALIGNMENT, old_align);
    (gl.pixel_storei)(GL_PACK_ROW_LENGTH, old_row);
    if let Some(b) = bind_buffer {
        b(GL_PIXEL_PACK_BUFFER, old_pbo as u32);
    }
    if let Some(b) = bind_fb {
        b(GL_READ_FRAMEBUFFER, old_fb as u32);
    }
    let base = buf.as_ptr();
    let pitch = w * 4;
    // GL rows are bottom-up
    write_frame(2, w, h, &|y| base.add(((h - 1 - y) * pitch) as usize));
}

extern "system" fn swap_hook(hdc: HDC) -> BOOL {
    unsafe { capture(hdc) };
    match HOOK.get() {
        Some(d) => d.call(hdc),
        None => FALSE,
    }
}

/// Hook when opengl32 is loaded in this process.
pub unsafe fn install() -> bool {
    if HOOK.get().is_some() {
        return true;
    }
    let Ok(gl) = GetModuleHandleW(w!("opengl32.dll")) else {
        return false;
    };
    let Ok(gdi) = GetModuleHandleW(w!("gdi32.dll")) else {
        return false;
    };
    let f = |m, n| GetProcAddress(m, n).map(|p| p as *const c_void);
    let (Some(rp), Some(rb), Some(gi), Some(ps), Some(cc), Some(gp), Some(swap)) = (
        f(gl, s!("glReadPixels")),
        f(gl, s!("glReadBuffer")),
        f(gl, s!("glGetIntegerv")),
        f(gl, s!("glPixelStorei")),
        f(gl, s!("wglGetCurrentContext")),
        f(gl, s!("wglGetProcAddress")),
        f(gdi, s!("SwapBuffers")),
    ) else {
        return false;
    };
    let _ = GL.set(Gl {
        read_pixels: std::mem::transmute(rp),
        read_buffer: std::mem::transmute(rb),
        get_integerv: std::mem::transmute(gi),
        pixel_storei: std::mem::transmute(ps),
        get_current_context: std::mem::transmute(cc),
        get_proc: std::mem::transmute(gp),
    });
    let target: SwapFn = std::mem::transmute(swap);
    match GenericDetour::<SwapFn>::new(target, swap_hook) {
        Ok(d) => {
            if d.enable().is_err() {
                return false;
            }
            HOOK.set(d).is_ok()
        }
        Err(_) => false,
    }
}
