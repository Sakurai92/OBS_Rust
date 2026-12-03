//! VST 2.x audio plugin host (port of plugins/obs-vst: VSTPlugin.cpp,
//! EditorWidget-win.cpp) using the plain VST 2.4 binary interface (no SDK).
//!
//! Settings keys match obs-vst: `plugin_path`, `chunk_data` (base64 of the
//! plugin chunk, or of the float parameters for plugins without chunks).
//! Editor windows run on their own UI thread; plugin state changes made in
//! the editor are written back through `take_chunk_updates`.

use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use windows::core::{HSTRING, PCSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

const MAGIC: i32 = i32::from_be_bytes(*b"VstP");
const EFF_OPEN: i32 = 0;
const EFF_CLOSE: i32 = 1;
const EFF_SET_SAMPLE_RATE: i32 = 10;
const EFF_SET_BLOCK_SIZE: i32 = 11;
const EFF_MAINS_CHANGED: i32 = 12;
const EFF_EDIT_GET_RECT: i32 = 13;
const EFF_EDIT_OPEN: i32 = 14;
const EFF_EDIT_CLOSE: i32 = 15;
const EFF_EDIT_IDLE: i32 = 19;
const EFF_GET_CHUNK: i32 = 23;
const EFF_SET_CHUNK: i32 = 24;
const EFF_START_PROCESS: i32 = 71;
const EFF_STOP_PROCESS: i32 = 72;
const FLAG_HAS_EDITOR: i32 = 1;
const FLAG_CAN_REPLACING: i32 = 1 << 4;
const FLAG_PROGRAM_CHUNKS: i32 = 1 << 5;
const BLOCK: usize = 1024; // AUDIO_OUTPUT_FRAMES

type Dispatcher = unsafe extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;
type ProcessFn = unsafe extern "C" fn(*mut AEffect, *mut *mut f32, *mut *mut f32, i32);
type SetParam = unsafe extern "C" fn(*mut AEffect, i32, f32);
type GetParam = unsafe extern "C" fn(*mut AEffect, i32) -> f32;
type HostCallback = unsafe extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;
type MainFn = unsafe extern "C" fn(HostCallback) -> *mut AEffect;

#[repr(C)]
pub struct AEffect {
    magic: i32,
    dispatcher: Dispatcher,
    _process: *mut c_void,
    set_parameter: SetParam,
    get_parameter: GetParam,
    num_programs: i32,
    num_params: i32,
    num_inputs: i32,
    num_outputs: i32,
    flags: i32,
    _resvd1: isize,
    _resvd2: isize,
    initial_delay: i32,
    _real_qualities: i32,
    _off_qualities: i32,
    _io_ratio: f32,
    _object: *mut c_void,
    _user: *mut c_void,
    unique_id: i32,
    version: i32,
    process_replacing: ProcessFn,
}

static RATE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(48_000);

unsafe extern "C" fn host_cb(
    _e: *mut AEffect,
    op: i32,
    _i: i32,
    _v: isize,
    ptr: *mut c_void,
    _o: f32,
) -> isize {
    match op {
        1 => 2400,                                   // audioMasterVersion
        16 => RATE.load(Ordering::Relaxed) as isize, // audioMasterGetSampleRate
        17 => BLOCK as isize,                        // audioMasterGetBlockSize
        32 | 33 => {
            // vendor / product string
            if !ptr.is_null() {
                let s: &[u8] = if op == 32 {
                    b"OBS Project\0"
                } else {
                    b"obs-rust\0"
                };
                std::ptr::copy_nonoverlapping(s.as_ptr(), ptr as *mut u8, s.len());
            }
            1
        }
        _ => 0,
    }
}

struct Plugin {
    _lib: HMODULE,
    effect: *mut AEffect,
}
unsafe impl Send for Plugin {}
unsafe impl Sync for Plugin {}

impl Plugin {
    unsafe fn dispatch(
        &self,
        op: i32,
        index: i32,
        value: isize,
        ptr: *mut c_void,
        opt: f32,
    ) -> isize {
        ((*self.effect).dispatcher)(self.effect, op, index, value, ptr, opt)
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        unsafe {
            self.dispatch(EFF_STOP_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
            self.dispatch(EFF_MAINS_CHANGED, 0, 0, std::ptr::null_mut(), 0.0);
            self.dispatch(EFF_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
            // the module stays loaded: some plugins crash when unloaded early
        }
    }
}

pub struct VstFilter {
    plugin: Arc<Plugin>,
    ins: Vec<Vec<f32>>,
    outs: Vec<Vec<f32>>,
}

/// Live instances by plugin path (for the editor button and state write-back).
static LIVE: Mutex<Vec<(String, Weak<Plugin>)>> = Mutex::new(Vec::new());
static UPDATES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn load(path: &str, rate: u32) -> Result<Plugin, String> {
    unsafe {
        let lib = LoadLibraryW(&HSTRING::from(path)).map_err(|e| format!("LoadLibrary: {e}"))?;
        let entry = GetProcAddress(lib, PCSTR(b"VSTPluginMain\0".as_ptr()))
            .or_else(|| GetProcAddress(lib, PCSTR(b"main\0".as_ptr())))
            .ok_or("not a VST 2 plugin (no VSTPluginMain)")?;
        let main: MainFn = std::mem::transmute(entry);
        RATE.store(rate, Ordering::Relaxed);
        let effect = main(host_cb);
        if effect.is_null() || (*effect).magic != MAGIC {
            return Err("VSTPluginMain failed".into());
        }
        if (*effect).flags & FLAG_CAN_REPLACING == 0 {
            return Err("plugin does not support processReplacing".into());
        }
        let p = Plugin { _lib: lib, effect };
        p.dispatch(EFF_OPEN, 0, 0, std::ptr::null_mut(), 0.0);
        p.dispatch(EFF_SET_SAMPLE_RATE, 0, 0, std::ptr::null_mut(), rate as f32);
        p.dispatch(
            EFF_SET_BLOCK_SIZE,
            0,
            BLOCK as isize,
            std::ptr::null_mut(),
            0.0,
        );
        p.dispatch(EFF_MAINS_CHANGED, 0, 1, std::ptr::null_mut(), 0.0);
        p.dispatch(EFF_START_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
        Ok(p)
    }
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// obs-vst VSTPlugin::getChunk
fn get_chunk(p: &Plugin) -> Option<String> {
    use base64::Engine;
    unsafe {
        let e = &*p.effect;
        if e.flags & FLAG_PROGRAM_CHUNKS != 0 {
            let mut ptr: *mut c_void = std::ptr::null_mut();
            let n = p.dispatch(EFF_GET_CHUNK, 1, 0, &mut ptr as *mut _ as *mut c_void, 0.0);
            if n > 0 && !ptr.is_null() {
                let bytes = std::slice::from_raw_parts(ptr as *const u8, n as usize);
                return Some(b64().encode(bytes));
            }
            None
        } else {
            let params: Vec<u8> = (0..e.num_params)
                .flat_map(|i| (e.get_parameter)(p.effect, i).to_le_bytes())
                .collect();
            Some(b64().encode(params))
        }
    }
}

/// obs-vst VSTPlugin::setChunk
fn set_chunk(p: &Plugin, data: &str) {
    use base64::Engine;
    let Ok(bytes) = b64().decode(data) else {
        return;
    };
    unsafe {
        let e = &*p.effect;
        if e.flags & FLAG_PROGRAM_CHUNKS != 0 {
            let mut b = bytes;
            p.dispatch(
                EFF_SET_CHUNK,
                1,
                b.len() as isize,
                b.as_mut_ptr() as *mut c_void,
                0.0,
            );
        } else {
            for (i, c) in bytes
                .chunks_exact(4)
                .enumerate()
                .take(e.num_params.max(0) as usize)
            {
                (e.set_parameter)(
                    p.effect,
                    i as i32,
                    f32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                );
            }
        }
    }
}

impl VstFilter {
    pub fn new(settings: &Map<String, Value>, rate: u32) -> Option<Self> {
        let path = settings
            .get("plugin_path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if path.is_empty() {
            return None;
        }
        let plugin = match load(&path, rate) {
            Ok(p) => Arc::new(p),
            Err(e) => {
                log::warn!("VST {path}: {e}");
                return None;
            }
        };
        if let Some(c) = settings.get("chunk_data").and_then(|v| v.as_str()) {
            if !c.is_empty() {
                set_chunk(&plugin, c);
            }
        }
        let mut live = LIVE.lock();
        live.retain(|(_, w)| w.strong_count() > 0);
        live.push((path.clone(), Arc::downgrade(&plugin)));
        Some(Self {
            plugin,
            ins: Vec::new(),
            outs: Vec::new(),
        })
    }
}

impl obsr_core::audio_filters::ExternalFilter for VstFilter {
    fn process(&mut self, planes: &mut [&mut [f32]]) {
        let n = planes.first().map(|p| p.len()).unwrap_or(0).min(BLOCK);
        if n == 0 {
            return;
        }
        let e = unsafe { &*self.plugin.effect };
        let (ni, no) = (e.num_inputs.max(0) as usize, e.num_outputs.max(0) as usize);
        self.ins.resize_with(ni, || vec![0.0; BLOCK]);
        self.outs.resize_with(no, || vec![0.0; BLOCK]);
        for (i, buf) in self.ins.iter_mut().enumerate() {
            // mono sources feed every plugin input
            let src = &planes[i.min(planes.len() - 1)];
            buf[..n].copy_from_slice(&src[..n]);
        }
        let mut inp: Vec<*mut f32> = self.ins.iter_mut().map(|v| v.as_mut_ptr()).collect();
        let mut outp: Vec<*mut f32> = self.outs.iter_mut().map(|v| v.as_mut_ptr()).collect();
        unsafe {
            (e.process_replacing)(
                self.plugin.effect,
                inp.as_mut_ptr(),
                outp.as_mut_ptr(),
                n as i32,
            );
        }
        if no == 0 {
            return;
        }
        for (ch, p) in planes.iter_mut().enumerate() {
            p[..n].copy_from_slice(&self.outs[ch.min(no - 1)][..n]);
        }
    }
}

/// Plugin state changes to store in filter settings: (plugin_path, chunk_data).
pub fn take_chunk_updates() -> Vec<(String, String)> {
    std::mem::take(&mut *UPDATES.lock())
}

/// Open the plugin's own editor window (EditorWidget). Returns false when no
/// running instance has that plugin or it has no editor.
pub fn open_editor(path: &str) -> bool {
    let plugin = LIVE
        .lock()
        .iter()
        .rev()
        .find(|(p, _)| p == path)
        .and_then(|(_, w)| w.upgrade());
    let Some(plugin) = plugin else { return false };
    if unsafe { (*plugin.effect).flags } & FLAG_HAS_EDITOR == 0 {
        return false;
    }
    let path = path.to_string();
    std::thread::spawn(move || unsafe { editor_thread(plugin, path) });
    true
}

unsafe extern "system" fn editor_wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::*;
    if m == WM_CLOSE {
        let _ = DestroyWindow(h);
        return LRESULT(0);
    }
    if m == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }
    DefWindowProcW(h, m, w, l)
}

#[repr(C)]
struct ERect {
    top: i16,
    left: i16,
    bottom: i16,
    right: i16,
}

unsafe fn editor_thread(plugin: Arc<Plugin>, path: String) {
    use windows::Win32::UI::WindowsAndMessaging::*;
    let inst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default();
    let class = windows::core::w!("obsr_vst_editor");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(editor_wndproc),
        hInstance: inst.into(),
        lpszClassName: class,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let title = HSTRING::from(
        std::path::Path::new(&path)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default(),
    );
    let Ok(hwnd) = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        &title,
        WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        400,
        300,
        None,
        None,
        inst,
        None,
    ) else {
        return;
    };
    plugin.dispatch(EFF_EDIT_OPEN, 0, 0, hwnd.0, 0.0);
    let mut rect: *mut ERect = std::ptr::null_mut();
    plugin.dispatch(
        EFF_EDIT_GET_RECT,
        0,
        0,
        &mut rect as *mut _ as *mut c_void,
        0.0,
    );
    if !rect.is_null() {
        let r = &*rect;
        let mut wr = RECT {
            left: 0,
            top: 0,
            right: (r.right - r.left) as i32,
            bottom: (r.bottom - r.top) as i32,
        };
        let _ = AdjustWindowRect(&mut wr, WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU, false);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            wr.right - wr.left,
            wr.bottom - wr.top,
            SWP_NOMOVE | SWP_NOZORDER,
        );
    }
    let _ = ShowWindow(hwnd, SW_SHOW);
    let mut msg = MSG::default();
    let mut last_chunk = get_chunk(&plugin);
    let mut ticks = 0u32;
    'outer: loop {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                break 'outer;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        plugin.dispatch(EFF_EDIT_IDLE, 0, 0, std::ptr::null_mut(), 0.0);
        ticks += 1;
        if ticks % 30 == 0 {
            // every ~0.5 s: remember changed state (obs-vst saves on change)
            let c = get_chunk(&plugin);
            if c != last_chunk {
                if let Some(c) = &c {
                    UPDATES.lock().push((path.clone(), c.clone()));
                }
                last_chunk = c;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    plugin.dispatch(EFF_EDIT_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
    if let Some(c) = get_chunk(&plugin) {
        UPDATES.lock().push((path, c));
    }
}

/// VST plugins in the usual folders (obs-vst's search paths).
pub fn find_plugins() -> Vec<String> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    for var in ["ProgramFiles", "CommonProgramFiles"] {
        if let Some(b) = std::env::var_os(var) {
            let b = std::path::PathBuf::from(b);
            dirs.push(b.join("VSTPlugins"));
            dirs.push(b.join("Steinberg/VSTPlugins"));
            dirs.push(b.join("VST2"));
            dirs.push(b.join("Common Files/VST2"));
            dirs.push(b.join("Common Files/Steinberg/VST2"));
        }
    }
    if let Some(v) = std::env::var_os("VST_PATH") {
        dirs.extend(std::env::split_paths(&v));
    }
    let mut out = Vec::new();
    fn walk(d: &std::path::Path, depth: u32, out: &mut Vec<String>) {
        if depth > 3 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, depth + 1, out);
            } else if p
                .extension()
                .and_then(|x| x.to_str())
                .map(|x| x.eq_ignore_ascii_case("dll"))
                .unwrap_or(false)
            {
                out.push(p.display().to_string());
            }
        }
    }
    for d in dirs {
        walk(&d, 0, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

/// Factory for obsr_core's external filters.
pub fn factory(
    id: &str,
    settings: &Map<String, Value>,
    rate: u32,
) -> Option<Box<dyn obsr_core::audio_filters::ExternalFilter>> {
    match id {
        "vst_filter" => VstFilter::new(settings, rate).map(|v| Box::new(v) as _),
        _ => None,
    }
}

#[allow(dead_code)]
fn _assert_send() {
    fn s<T: Send>() {}
    s::<VstFilter>();
}
