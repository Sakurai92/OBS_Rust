//! ASIO input ("asio_input_capture", the id of the obs-asio plugin):
//! a minimal ASIO host. Drivers are the COM objects registered under
//! HKLM\SOFTWARE\ASIO; the IASIO interface is called through its vtable.
//! ASIO allows one driver per process, so one capture runs at a time.

use std::ffi::c_void;
use std::sync::Mutex;

use windows::core::{GUID, HSTRING, PCWSTR};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Registry::*;

use crate::clock::now_ns;
use crate::wasapi::AudioSink;

/// (driver name, CLSID)
pub fn drivers() -> Vec<(String, String)> {
    let mut out = Vec::new();
    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            &HSTRING::from("SOFTWARE\\ASIO"),
            0,
            KEY_READ,
            &mut root,
        )
        .is_err()
        {
            return out;
        }
        let mut i = 0;
        loop {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(
                root,
                i,
                windows::core::PWSTR(name.as_mut_ptr()),
                &mut len,
                None,
                windows::core::PWSTR::null(),
                None,
                None,
            )
            .is_err()
            {
                break;
            }
            i += 1;
            let n = String::from_utf16_lossy(&name[..len as usize]);
            let mut buf = [0u16; 128];
            let mut sz = (buf.len() * 2) as u32;
            if RegGetValueW(
                root,
                &HSTRING::from(n.as_str()),
                &HSTRING::from("CLSID"),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut sz),
            )
            .is_ok()
            {
                let clsid = String::from_utf16_lossy(&buf[..(sz as usize / 2).saturating_sub(1)]);
                out.push((n, clsid));
            }
        }
        let _ = RegCloseKey(root);
    }
    out
}

// ---- IASIO (vtable after IUnknown), ASIO 2 ABI
#[repr(C)]
struct Vtbl {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    init: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    get_driver_name: unsafe extern "system" fn(*mut c_void, *mut u8),
    get_driver_version: unsafe extern "system" fn(*mut c_void) -> i32,
    get_error_message: unsafe extern "system" fn(*mut c_void, *mut u8),
    start: unsafe extern "system" fn(*mut c_void) -> i32,
    stop: unsafe extern "system" fn(*mut c_void) -> i32,
    get_channels: unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32) -> i32,
    get_latencies: unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32) -> i32,
    get_buffer_size:
        unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32, *mut i32, *mut i32) -> i32,
    can_sample_rate: unsafe extern "system" fn(*mut c_void, f64) -> i32,
    get_sample_rate: unsafe extern "system" fn(*mut c_void, *mut f64) -> i32,
    set_sample_rate: unsafe extern "system" fn(*mut c_void, f64) -> i32,
    get_clock_sources: usize,
    set_clock_source: usize,
    get_sample_position: usize,
    get_channel_info: unsafe extern "system" fn(*mut c_void, *mut ChannelInfo) -> i32,
    create_buffers:
        unsafe extern "system" fn(*mut c_void, *mut BufferInfo, i32, i32, *const Callbacks) -> i32,
    dispose_buffers: unsafe extern "system" fn(*mut c_void) -> i32,
    control_panel: unsafe extern "system" fn(*mut c_void) -> i32,
    future: usize,
    output_ready: usize,
}

#[repr(C)]
struct ChannelInfo {
    channel: i32,
    is_input: i32,
    is_active: i32,
    group: i32,
    sample_type: i32,
    name: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BufferInfo {
    is_input: i32,
    channel: i32,
    buffers: [*mut c_void; 2],
}

#[repr(C)]
struct Callbacks {
    buffer_switch: extern "C" fn(i32, i32),
    sample_rate_changed: extern "C" fn(f64),
    asio_message: extern "C" fn(i32, i32, *mut c_void, *mut f64) -> i32,
    buffer_switch_time_info: extern "C" fn(*mut c_void, i32, i32) -> *mut c_void,
}

// ASIOSampleType
const INT16_LSB: i32 = 16;
const INT24_LSB: i32 = 17;
const INT32_LSB: i32 = 18;
const FLOAT32_LSB: i32 = 19;
const FLOAT64_LSB: i32 = 20;

struct Running {
    bufs: Vec<BufferInfo>,
    types: Vec<i32>,
    size: usize,
    rate: u32,
    /// output channel → input channel index (-1 = silent), obs-asio "route N"
    routes: Vec<i32>,
    sink: AudioSink,
    planes: Vec<Vec<f32>>,
}

unsafe impl Send for Running {}

static RUN: Mutex<Option<Running>> = Mutex::new(None);

fn to_f32(ptr: *const c_void, ty: i32, n: usize, out: &mut [f32]) {
    unsafe {
        match ty {
            INT16_LSB => {
                let s = std::slice::from_raw_parts(ptr as *const i16, n);
                for (o, v) in out.iter_mut().zip(s) {
                    *o = *v as f32 / 32768.0;
                }
            }
            INT24_LSB => {
                let s = std::slice::from_raw_parts(ptr as *const u8, n * 3);
                for (o, c) in out.iter_mut().zip(s.chunks_exact(3)) {
                    let v = ((c[0] as i32) << 8 | (c[1] as i32) << 16 | (c[2] as i32) << 24) >> 8;
                    *o = v as f32 / 8_388_608.0;
                }
            }
            INT32_LSB => {
                let s = std::slice::from_raw_parts(ptr as *const i32, n);
                for (o, v) in out.iter_mut().zip(s) {
                    *o = *v as f32 / 2_147_483_648.0;
                }
            }
            FLOAT32_LSB => out.copy_from_slice(std::slice::from_raw_parts(ptr as *const f32, n)),
            FLOAT64_LSB => {
                let s = std::slice::from_raw_parts(ptr as *const f64, n);
                for (o, v) in out.iter_mut().zip(s) {
                    *o = *v as f32;
                }
            }
            _ => out.fill(0.0),
        }
    }
}

extern "C" fn buffer_switch(index: i32, _direct: i32) {
    let ts = now_ns();
    let mut g = RUN.lock().unwrap();
    let Some(r) = g.as_mut() else { return };
    let n = r.size;
    let idx = (index & 1) as usize;
    for (ch, plane) in r.planes.iter_mut().enumerate() {
        plane.resize(n, 0.0);
        match r
            .routes
            .get(ch)
            .copied()
            .filter(|x| *x >= 0 && (*x as usize) < r.bufs.len())
        {
            Some(src) => {
                let s = src as usize;
                to_f32(r.bufs[s].buffers[idx], r.types[s], n, plane);
            }
            None => plane.fill(0.0),
        }
    }
    let refs: Vec<&[f32]> = r.planes.iter().map(|p| p.as_slice()).collect();
    // the samples were captured one buffer ago
    let start = ts.saturating_sub(n as u64 * 1_000_000_000 / r.rate.max(1) as u64);
    (r.sink)(start, r.rate, &refs);
}

extern "C" fn rate_changed(_: f64) {}

extern "C" fn asio_message(selector: i32, value: i32, _m: *mut c_void, _o: *mut f64) -> i32 {
    match selector {
        1 => matches!(value, 1 | 2 | 3) as i32, // kAsioSelectorSupported
        2 => 2,                                 // kAsioEngineVersion
        3 => 1,                                 // kAsioResetRequest (acknowledged)
        _ => 0,
    }
}

extern "C" fn buffer_switch_time_info(params: *mut c_void, index: i32, direct: i32) -> *mut c_void {
    buffer_switch(index, direct);
    params
}

static CALLBACKS: Callbacks = Callbacks {
    buffer_switch,
    sample_rate_changed: rate_changed,
    asio_message,
    buffer_switch_time_info,
};

pub struct AsioCapture {
    obj: *mut c_void,
}

unsafe impl Send for AsioCapture {}

impl AsioCapture {
    fn vt(&self) -> &Vtbl {
        unsafe { &**(self.obj as *const *const Vtbl) }
    }

    /// `routes[i]` = input channel for output channel i (-1 = none).
    pub fn start(
        driver: &str,
        routes: Vec<i32>,
        channels: usize,
        sink: AudioSink,
    ) -> Result<Self, String> {
        if RUN.lock().unwrap().is_some() {
            return Err("ASIO ドライバは同時に1つしか使えません".into());
        }
        let (_, clsid) = drivers()
            .into_iter()
            .find(|d| d.0 == driver)
            .ok_or_else(|| format!("ASIO ドライバ「{driver}」が見つかりません"))?;
        let guid = parse_guid(&clsid).ok_or("ASIO: CLSID が不正です")?;
        unsafe {
            // ASIO drivers implement the interface with IID = their CLSID
            let unk: windows::core::IUnknown = CoCreateInstance(&guid, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("ASIO: {e}"))?;
            let mut obj: *mut c_void = std::ptr::null_mut();
            windows::core::Interface::query(&unk, &guid, &mut obj)
                .ok()
                .map_err(|e| format!("ASIO: {e}"))?;
            let me = AsioCapture { obj };
            let vt = me.vt();
            if (vt.init)(me.obj, std::ptr::null_mut()) == 0 {
                let mut msg = [0u8; 128];
                (vt.get_error_message)(me.obj, msg.as_mut_ptr());
                let end = msg.iter().position(|b| *b == 0).unwrap_or(0);
                return Err(format!(
                    "ASIO の初期化に失敗: {}",
                    String::from_utf8_lossy(&msg[..end])
                ));
            }
            let (mut ins, mut outs) = (0i32, 0i32);
            (vt.get_channels)(me.obj, &mut ins, &mut outs);
            let (mut min, mut max, mut pref, mut gran) = (0i32, 0i32, 0i32, 0i32);
            (vt.get_buffer_size)(me.obj, &mut min, &mut max, &mut pref, &mut gran);
            let mut rate = 0f64;
            (vt.get_sample_rate)(me.obj, &mut rate);
            let ins = ins.clamp(0, 64);
            let mut bufs: Vec<BufferInfo> = (0..ins)
                .map(|c| BufferInfo {
                    is_input: 1,
                    channel: c,
                    buffers: [std::ptr::null_mut(); 2],
                })
                .collect();
            let types: Vec<i32> = (0..ins)
                .map(|c| {
                    let mut ci = ChannelInfo {
                        channel: c,
                        is_input: 1,
                        is_active: 0,
                        group: 0,
                        sample_type: 0,
                        name: [0; 32],
                    };
                    (vt.get_channel_info)(me.obj, &mut ci);
                    ci.sample_type
                })
                .collect();
            let st = (vt.create_buffers)(me.obj, bufs.as_mut_ptr(), ins, pref.max(32), &CALLBACKS);
            if st != 0 {
                return Err(format!("ASIO: createBuffers 失敗 ({st})"));
            }
            *RUN.lock().unwrap() = Some(Running {
                bufs,
                types,
                size: pref.max(32) as usize,
                rate: if rate > 0.0 { rate as u32 } else { 48000 },
                routes,
                sink,
                planes: vec![Vec::new(); channels.max(1)],
            });
            if (vt.start)(me.obj) != 0 {
                *RUN.lock().unwrap() = None;
                (vt.dispose_buffers)(me.obj);
                return Err("ASIO: start 失敗".into());
            }
            log::info!("ASIO: {driver} {ins} inputs, {pref} frames @ {rate} Hz");
            Ok(me)
        }
    }

    /// The driver's own settings window.
    pub fn control_panel(&self) {
        unsafe {
            (self.vt().control_panel)(self.obj);
        }
    }
}

impl Drop for AsioCapture {
    fn drop(&mut self) {
        unsafe {
            let vt = self.vt();
            (vt.stop)(self.obj);
            (vt.dispose_buffers)(self.obj);
            *RUN.lock().unwrap() = None;
            (vt.release)(self.obj);
        }
    }
}

/// Input channel names of a driver (for the routing UI), cached.
pub fn input_names(driver: &str) -> Vec<String> {
    static CACHE: Mutex<Option<std::collections::HashMap<String, Vec<String>>>> = Mutex::new(None);
    if let Some(v) = CACHE
        .lock()
        .unwrap()
        .get_or_insert_with(Default::default)
        .get(driver)
    {
        return v.clone();
    }
    // not while the driver is in use (it would return nothing); else cache
    if RUN.lock().unwrap().is_some() {
        return Vec::new();
    }
    let v = query_input_names(driver);
    CACHE
        .lock()
        .unwrap()
        .get_or_insert_with(Default::default)
        .insert(driver.to_string(), v.clone());
    v
}

fn query_input_names(driver: &str) -> Vec<String> {
    let Some((_, clsid)) = drivers().into_iter().find(|d| d.0 == driver) else {
        return Vec::new();
    };
    let Some(guid) = parse_guid(&clsid) else {
        return Vec::new();
    };
    if RUN.lock().unwrap().is_some() {
        return Vec::new();
    }
    unsafe {
        let Ok(unk) =
            CoCreateInstance::<_, windows::core::IUnknown>(&guid, None, CLSCTX_INPROC_SERVER)
        else {
            return Vec::new();
        };
        let mut obj: *mut c_void = std::ptr::null_mut();
        if windows::core::Interface::query(&unk, &guid, &mut obj).is_err() {
            return Vec::new();
        }
        let vt = &**(obj as *const *const Vtbl);
        let mut out = Vec::new();
        if (vt.init)(obj, std::ptr::null_mut()) != 0 {
            let (mut ins, mut outs) = (0i32, 0i32);
            (vt.get_channels)(obj, &mut ins, &mut outs);
            for c in 0..ins.clamp(0, 64) {
                let mut ci = ChannelInfo {
                    channel: c,
                    is_input: 1,
                    is_active: 0,
                    group: 0,
                    sample_type: 0,
                    name: [0; 32],
                };
                (vt.get_channel_info)(obj, &mut ci);
                let end = ci.name.iter().position(|b| *b == 0).unwrap_or(32);
                out.push(String::from_utf8_lossy(&ci.name[..end]).into_owned());
            }
        }
        (vt.release)(obj);
        out
    }
}

/// "{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}" → GUID (no panics on bad input)
fn parse_guid(s: &str) -> Option<GUID> {
    let h: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if h.len() != 32 {
        return None;
    }
    let p = |a: usize, b: usize| u64::from_str_radix(&h[a..b], 16).ok();
    let mut d4 = [0u8; 8];
    for (i, d) in d4.iter_mut().enumerate() {
        *d = p(16 + i * 2, 18 + i * 2)? as u8;
    }
    Some(GUID::from_values(
        p(0, 8)? as u32,
        p(8, 12)? as u16,
        p(12, 16)? as u16,
        d4,
    ))
}

#[allow(dead_code)]
fn _unused(_: PCWSTR) {}
