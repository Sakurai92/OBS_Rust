//! Test target for the 32-bit hook: an OpenGL window cleared to green
//! (built for i686 in CI as obsr_gl_child32.exe).

#[cfg(windows)]
fn main() {
    use windows::Win32::Graphics::Gdi::GetDC;
    use windows::Win32::Graphics::OpenGL::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            windows::core::w!("STATIC"),
            windows::core::w!("obsr gl32 test"),
            WS_POPUP | WS_VISIBLE,
            0,
            0,
            40,
            30,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let dc = GetDC(hwnd);
        let pfd = PIXELFORMATDESCRIPTOR {
            nSize: std::mem::size_of::<PIXELFORMATDESCRIPTOR>() as u16,
            nVersion: 1,
            dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
            iPixelType: PFD_TYPE_RGBA,
            cColorBits: 32,
            cAlphaBits: 8,
            ..Default::default()
        };
        let pf = ChoosePixelFormat(dc, &pfd);
        SetPixelFormat(dc, pf, &pfd).unwrap();
        let rc = wglCreateContext(dc).unwrap();
        wglMakeCurrent(dc, rc).unwrap();
        let t0 = std::time::Instant::now();
        while t0.elapsed().as_secs() < 40 {
            glClearColor(0.0, 1.0, 0.0, 1.0);
            glClear(GL_COLOR_BUFFER_BIT);
            let _ = SwapBuffers(dc);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    }
}

#[cfg(not(windows))]
fn main() {}
