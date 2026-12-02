//! VST 2.x plug-in host (port of plugins/obs-vst): loads a plug-in DLL,
//! runs it as the "vst_filter" audio filter, opens its editor in a window
//! and stores its state in the filter settings exactly like OBS
//! ("plugin_path", "chunk_data" = base64 of effGetChunk or of the raw float
//! parameters, "chunk_hash").

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use base64::Engine as _;
use obsr_core::audio_filters::AudioFilter;
use serde_json::{Map, Value};
use windows::core::{w, HSTRING, PCSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::*;

const BLOCK: usize = 512;
const MAGIC: i32 = 0x5673_7450; // 'VstP'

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
const EFF_GET_EFFECT_NAME: i32 = 45;
const EFF_START_PROCESS: i32 = 71;
const EFF_STOP_PROCESS: i32 = 72;
const FLAG_HAS_EDITOR: i32 = 1;
const FLAG_CAN_REPLACING: i32 = 1 << 4;
const FLAG_PROGRAM_CHUNKS: i32 = 1 << 5;

type Dispatcher = unsafe extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;
type Process = unsafe extern "C" fn(*mut AEffect, *mut *mut f32, *mut *mut f32, i32);
type SetParam = unsafe extern "C" fn(*mut AEffect, i32, f32);
type GetParam = unsafe extern "C" fn(*mut AEffect, i32) -> f32;
type HostCb = unsafe extern "C" fn(*mut AEffect, i32, i32, isize, *mut c_void, f32) -> isize;
type MainFn = unsafe extern "C" fn(HostCb) -> *mut AEffect;

#[repr(C)]
struct AEffect {
    magic: i32,
    dispatcher: Dispatcher,
    process: Option<Process>,
    set_parameter: SetParam,
    get_parameter: GetParam,
    num_programs: i32,
    num_params: i32,
    num_inputs: i32,
    num_outputs: i32,
    flags: i32,
    resvd1: isize,
    resvd2: isize,
    initial_delay: i32,
    real_qualities: i32,
    off_qualities: i32,
    io_ratio: f32,
    object: *mut c_void,
    user: *mut c_void,
    unique_id: i32,
    version: i32,
    process_replacing: Option<Process>,
    process_double_replacing: *mut c_void,
    future: [u8; 56],
}

#[repr(C)]
struct ERect {
    top: i16,
    left: i16,
    bottom: i16,
    right: i16,
}

static SAMPLE_RATE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(48000);

unsafe extern "C" fn host_cb(
    _e: *mut AEffect,
    op: i32,
    _i: i32,
    _v: isize,
    ptr: *mut c_void,
    _o: f32,
) -> isize {
    match op {
        1 => 2400, // audioMasterVersion
        16 => SAMPLE_RATE.load(std::sync::atomic::Ordering::Relaxed) as isize,
        17 => BLOCK as isize,
        23 => 0, // audioMasterGetCurrentProcessLevel
        19 => 1, // audioMasterWillReplaceOrAccumulate
        32 | 33 => {
            // vendor / product string (max 64)
            if !ptr.is_null() {
                let s = if op == 32 {
                    b"OBS_Rust\0".as_slice()
                } else {
                    b"OBS_Rust VST host\0".as_slice()
                };
                std::ptr::copy_nonoverlapping(s.as_ptr(), ptr as *mut u8, s.len());
                return 1;
            }
            0
        }
        _ => 0,
    }
}

/// A loaded plug-in instance.
pub struct Plugin {
    lib: HMODULE,
    effect: *mut AEffect,
    pub path: PathBuf,
    pub name: String,
    channels: usize,
    inputs: Vec<Vec<f32>>,
    outputs: Vec<Vec<f32>>,
    editor: Option<isize>, // HWND of the open editor window
}

unsafe impl Send for Plugin {}

impl Plugin {
    pub fn load(path: &Path, sample_rate: u32) -> Result<Plugin, String> {
        unsafe {
            let lib = LoadLibraryW(&HSTRING::from(path.as_os_str()))
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let entry = GetProcAddress(lib, PCSTR(b"VSTPluginMain\0".as_ptr()))
                .or_else(|| GetProcAddress(lib, PCSTR(b"VstPluginMain()\0".as_ptr())))
                .or_else(|| GetProcAddress(lib, PCSTR(b"main\0".as_ptr())));
            let Some(entry) = entry else {
                let _ = FreeLibrary(lib);
                return Err(format!(
                    "{} は VST 2.x プラグインではありません",
                    path.display()
                ));
            };
            let main: MainFn = std::mem::transmute(entry);
            let effect = main(host_cb);
            if effect.is_null() || (*effect).magic != MAGIC {
                let _ = FreeLibrary(lib);
                return Err(format!("{}: プラグインを初期化できません", path.display()));
            }
            let mut p = Plugin {
                lib,
                effect,
                path: path.to_path_buf(),
                name: String::new(),
                channels: 0,
                inputs: Vec::new(),
                outputs: Vec::new(),
                editor: None,
            };
            p.dispatch(EFF_OPEN, 0, 0, std::ptr::null_mut(), 0.0);
            let mut name = [0u8; 65];
            p.dispatch(EFF_GET_EFFECT_NAME, 0, 0, name.as_mut_ptr().cast(), 0.0);
            p.name =
                String::from_utf8_lossy(&name[..name.iter().position(|b| *b == 0).unwrap_or(64)])
                    .into_owned();
            if p.name.is_empty() {
                p.name = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
            }
            SAMPLE_RATE.store(sample_rate, std::sync::atomic::Ordering::Relaxed);
            p.dispatch(
                EFF_SET_SAMPLE_RATE,
                0,
                0,
                std::ptr::null_mut(),
                sample_rate as f32,
            );
            p.dispatch(
                EFF_SET_BLOCK_SIZE,
                0,
                BLOCK as isize,
                std::ptr::null_mut(),
                0.0,
            );
            p.dispatch(EFF_MAINS_CHANGED, 0, 1, std::ptr::null_mut(), 0.0);
            p.dispatch(EFF_START_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
            let e = &*effect;
            let ins = e.num_inputs.max(0) as usize;
            let outs = e.num_outputs.max(0) as usize;
            p.inputs = vec![vec![0.0; BLOCK]; ins.max(1)];
            p.outputs = vec![vec![0.0; BLOCK]; outs.max(1)];
            Ok(p)
        }
    }

    fn dispatch(&self, op: i32, index: i32, value: isize, ptr: *mut c_void, opt: f32) -> isize {
        unsafe { ((*self.effect).dispatcher)(self.effect, op, index, value, ptr, opt) }
    }

    fn has_editor(&self) -> bool {
        unsafe { (*self.effect).flags & FLAG_HAS_EDITOR != 0 }
    }

    /// OBS' getChunk: the program chunk, or the raw float parameters.
    pub fn chunk(&self) -> String {
        let b64 = base64::engine::general_purpose::STANDARD;
        unsafe {
            let e = &*self.effect;
            if e.flags & FLAG_PROGRAM_CHUNKS != 0 {
                let mut buf: *mut c_void = std::ptr::null_mut();
                let n = self.dispatch(
                    EFF_GET_CHUNK,
                    1,
                    0,
                    (&mut buf as *mut *mut c_void).cast(),
                    0.0,
                );
                if n > 0 && !buf.is_null() {
                    return b64.encode(std::slice::from_raw_parts(buf as *const u8, n as usize));
                }
                String::new()
            } else {
                let mut bytes = Vec::with_capacity(e.num_params.max(0) as usize * 4);
                for i in 0..e.num_params {
                    bytes.extend_from_slice(&(e.get_parameter)(self.effect, i).to_le_bytes());
                }
                b64.encode(bytes)
            }
        }
    }

    pub fn set_chunk(&self, data: &str) {
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.trim()) else {
            return;
        };
        unsafe {
            let e = &*self.effect;
            if e.flags & FLAG_PROGRAM_CHUNKS != 0 {
                let mut bytes = bytes;
                self.dispatch(
                    EFF_SET_CHUNK,
                    1,
                    bytes.len() as isize,
                    bytes.as_mut_ptr().cast(),
                    0.0,
                );
            } else {
                let params: Vec<f32> = bytes
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect();
                if params.len() == e.num_params.max(0) as usize {
                    for (i, v) in params.into_iter().enumerate() {
                        (e.set_parameter)(self.effect, i as i32, v);
                    }
                }
            }
        }
    }

    /// Process planar audio in place, BLOCK frames at a time (like obs-vst).
    pub fn process(&mut self, planes: &mut [Vec<f32>]) {
        let Some(proc_) = (unsafe { (*self.effect).process_replacing }) else {
            return;
        };
        if unsafe { (*self.effect).flags } & FLAG_CAN_REPLACING == 0 {
            return;
        }
        self.channels = planes.len();
        let frames = planes.first().map(|p| p.len()).unwrap_or(0);
        let mut pos = 0;
        while pos < frames {
            let n = (frames - pos).min(BLOCK);
            for (i, inp) in self.inputs.iter_mut().enumerate() {
                match planes.get(i) {
                    Some(p) => inp[..n].copy_from_slice(&p[pos..pos + n]),
                    None => inp[..n].fill(0.0),
                }
            }
            for o in &mut self.outputs {
                o.fill(0.0);
            }
            let mut ip: Vec<*mut f32> = self.inputs.iter_mut().map(|v| v.as_mut_ptr()).collect();
            let mut op: Vec<*mut f32> = self.outputs.iter_mut().map(|v| v.as_mut_ptr()).collect();
            unsafe { proc_(self.effect, ip.as_mut_ptr(), op.as_mut_ptr(), n as i32) };
            for (i, p) in planes.iter_mut().enumerate() {
                // mono plug-ins: feed their single output to every channel
                let o = self.outputs.get(i).unwrap_or(&self.outputs[0]);
                p[pos..pos + n].copy_from_slice(&o[..n]);
            }
            pos += n;
        }
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        self.dispatch(EFF_STOP_PROCESS, 0, 0, std::ptr::null_mut(), 0.0);
        self.dispatch(EFF_MAINS_CHANGED, 0, 0, std::ptr::null_mut(), 0.0);
        self.dispatch(EFF_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
        unsafe {
            let _ = FreeLibrary(self.lib);
        }
    }
}

// --------------------------------------------------------------- registry
//
// Plug-in instances are keyed by "source/filter" so rebuilding a filter chain
// (any settings change) keeps the same instance and its open editor.

type Shared = Arc<Mutex<Plugin>>;

fn registry() -> &'static Mutex<HashMap<String, Weak<Mutex<Plugin>>>> {
    static R: OnceLock<Mutex<HashMap<String, Weak<Mutex<Plugin>>>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

fn editors() -> &'static Mutex<HashMap<String, Shared>> {
    static E: OnceLock<Mutex<HashMap<String, Shared>>> = OnceLock::new();
    E.get_or_init(Default::default)
}

/// (key, plugin_path, chunk_data) produced when an editor closes; the UI
/// writes them into the filter settings.
fn chunks() -> &'static Mutex<Vec<(String, String, String)>> {
    static C: OnceLock<Mutex<Vec<(String, String, String)>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

pub fn take_chunk_updates() -> Vec<(String, String, String)> {
    std::mem::take(&mut *chunks().lock().unwrap())
}

struct VstFilter(Shared);

impl AudioFilter for VstFilter {
    fn process(&mut self, planes: &mut [Vec<f32>]) {
        if let Ok(mut p) = self.0.lock() {
            p.process(planes);
        }
    }
}

/// Factory for obsr_core's external filters ("vst_filter").
/// Safe mode: third-party (VST) plugins are not loaded.
pub static DISABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn create_filter(
    id: &str,
    s: &Map<String, Value>,
    sample_rate: u32,
    _channels: usize,
) -> Option<Box<dyn AudioFilter>> {
    if id == "nvidia_audiofx_filter" {
        return crate::nvafx::create(s, sample_rate, _channels);
    }
    if id != "vst_filter" || DISABLED.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let path = s.get("plugin_path").and_then(|v| v.as_str()).unwrap_or("");
    if path.is_empty() {
        return None;
    }
    let key = s
        .get("__key")
        .and_then(|v| v.as_str())
        .unwrap_or(path)
        .to_string();
    let mut reg = registry().lock().unwrap();
    reg.retain(|_, w| w.strong_count() > 0);
    if let Some(p) = reg.get(&key).and_then(Weak::upgrade) {
        if p.lock().map(|p| p.path == Path::new(path)).unwrap_or(false) {
            return Some(Box::new(VstFilter(p)));
        }
        close_editor(&key);
    }
    match Plugin::load(Path::new(path), sample_rate) {
        Ok(p) => {
            if let Some(c) = s
                .get("chunk_data")
                .and_then(|v| v.as_str())
                .filter(|c| !c.is_empty())
            {
                p.set_chunk(c);
            }
            let shared = Arc::new(Mutex::new(p));
            reg.insert(key.clone(), Arc::downgrade(&shared));
            if s.get("open_when_active_vst_settings")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                drop(reg);
                open_editor_for(&key, shared.clone());
            }
            Some(Box::new(VstFilter(shared)))
        }
        Err(e) => {
            log::warn!("VST: {e}");
            None
        }
    }
}

/// Plug-in DLLs found in OBS' VST search folders (and %VST_PATH%).
pub fn scan() -> Vec<(String, PathBuf)> {
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    let mut dirs = vec![
        format!("{}/VST2", env("CommonProgramFiles")),
        format!("{}/Steinberg/VST2", env("CommonProgramFiles")),
        format!("{}/VSTPlugins/", env("CommonProgramFiles")),
        format!("{}/VSTPlugins/", env("ProgramFiles")),
        format!("{}/Steinberg/VSTPlugins/", env("ProgramFiles")),
    ];
    if let Ok(v) = std::env::var("VST_PATH") {
        dirs.extend(v.split(';').map(String::from));
    }
    let mut out = Vec::new();
    fn walk(d: &Path, out: &mut Vec<(String, PathBuf)>, depth: u32) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && depth < 4 {
                walk(&p, out, depth + 1);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll")) {
                let name = p
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                out.push((name, p));
            }
        }
    }
    for d in dirs {
        walk(Path::new(&d), &mut out, 0);
    }
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    out.dedup_by(|a, b| a.1 == b.1);
    out
}

pub fn editor_open(key: &str) -> bool {
    editors().lock().unwrap().contains_key(key)
}

/// "プラグインインターフェイスを開く"
pub fn open_editor(key: &str) -> Result<(), String> {
    let p = registry()
        .lock()
        .unwrap()
        .get(key)
        .and_then(Weak::upgrade)
        .ok_or(
            "プラグインが読み込まれていません（フィルタを有効にしてプラグインを選択してください）",
        )?;
    if !p.lock().map(|p| p.has_editor()).unwrap_or(false) {
        return Err("このプラグインにはインターフェイスがありません".into());
    }
    open_editor_for(key, p);
    Ok(())
}

fn open_editor_for(key: &str, p: Shared) {
    if editor_open(key) {
        return;
    }
    editors().lock().unwrap().insert(key.to_string(), p.clone());
    let key = key.to_string();
    std::thread::spawn(move || editor_thread(key, p));
}

/// "プラグインインターフェイスを閉じる"
pub fn close_editor(key: &str) {
    if let Some(p) = editors().lock().unwrap().get(key) {
        if let Some(h) = p.lock().ok().and_then(|p| p.editor) {
            unsafe {
                let _ = PostMessageW(HWND(h as *mut c_void), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_CLOSE {
        // the plug-in editor is closed (effEditClose) before the window goes
        PostQuitMessage(0);
        return LRESULT(0);
    }
    DefWindowProcW(h, m, w, l)
}

fn editor_thread(key: String, p: Shared) {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("OBS_RustVstEditor");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let title = p.lock().map(|p| p.name.clone()).unwrap_or_default();
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            &HSTRING::from(title),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            400,
            300,
            None,
            None,
            inst,
            None,
        ) else {
            editors().lock().unwrap().remove(&key);
            return;
        };
        {
            let mut pl = p.lock().unwrap();
            pl.dispatch(EFF_EDIT_OPEN, 0, 0, hwnd.0, 0.0);
            let mut rect: *mut ERect = std::ptr::null_mut();
            pl.dispatch(
                EFF_EDIT_GET_RECT,
                0,
                0,
                (&mut rect as *mut *mut ERect).cast(),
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
                let _ = AdjustWindowRect(&mut wr, style, false);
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
            pl.editor = Some(hwnd.0 as isize);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let mut msg = MSG::default();
        'outer: loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'outer;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if let Ok(pl) = p.lock() {
                pl.dispatch(EFF_EDIT_IDLE, 0, 0, std::ptr::null_mut(), 0.0);
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        if let Ok(mut pl) = p.lock() {
            pl.dispatch(EFF_EDIT_CLOSE, 0, 0, std::ptr::null_mut(), 0.0);
            pl.editor = None;
            chunks().lock().unwrap().push((
                key.clone(),
                pl.path.to_string_lossy().into_owned(),
                pl.chunk(),
            ));
        }
        let _ = DestroyWindow(hwnd);
        editors().lock().unwrap().remove(&key);
    }
}
