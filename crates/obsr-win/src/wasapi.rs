//! WASAPI capture (input devices and output loopback).
//! Port (by behaviour) of plugins/win-wasapi/win-wasapi.cpp.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use windows::core::{Interface, Result, GUID, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

#[derive(Clone, Debug)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
}

pub fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    com_init();
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// Capture endpoint for a DirectShow audio device name (win-dshow audio).
/// DirectShow names are the endpoint friendly name, cut to 31 characters.
pub fn endpoint_for_dshow_name(name: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    let list = devices(false);
    list.iter()
        .find(|d| d.name == name)
        .or_else(|| list.iter().find(|d| d.name.starts_with(name)))
        .map(|d| d.id.clone())
}

/// List active devices. `output = true` lists render devices (for loopback capture).
pub fn devices(output: bool) -> Vec<AudioDevice> {
    let mut list = Vec::new();
    let Ok(e) = enumerator() else { return list };
    let flow = if output { eRender } else { eCapture };
    unsafe {
        let Ok(coll) = e.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else {
            return list;
        };
        let n = coll.GetCount().unwrap_or(0);
        for i in 0..n {
            let Ok(dev) = coll.Item(i) else { continue };
            let id = dev.GetId().ok().and_then(|p| {
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0 as _));
                s
            });
            let name = dev
                .OpenPropertyStore(STGM_READ)
                .and_then(|ps| ps.GetValue(&PKEY_Device_FriendlyName))
                .map(|v| v.to_string())
                .unwrap_or_default();
            if let Some(id) = id {
                list.push(AudioDevice { id, name });
            }
        }
    }
    list
}

/// Planar f32 samples at the device rate, timestamped in `crate::clock` ns.
pub type AudioSink = Box<dyn FnMut(u64, u32, &[&[f32]]) + Send>;

pub struct WasapiCapture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WasapiCapture {
    /// `device_id` is "default" or an endpoint id (OBS' `device_id` setting).
    pub fn start(device_id: String, loopback: bool, sink: AudioSink) -> Self {
        Self::start_ex(device_id, loopback, None, sink)
    }

    /// Application audio capture (win-wasapi "wasapi_process_output_capture"):
    /// `process` resolves the target PID on each (re)connect.
    pub fn start_process(process: Box<dyn Fn() -> Option<u32> + Send>, sink: AudioSink) -> Self {
        Self::start_ex(String::new(), true, Some(process), sink)
    }

    fn start_ex(
        device_id: String,
        loopback: bool,
        process: Option<Box<dyn Fn() -> Option<u32> + Send>>,
        mut sink: AudioSink,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let thread = std::thread::Builder::new()
            .name(format!(
                "wasapi: {}",
                if loopback { "output" } else { "input" }
            ))
            .spawn(move || {
                // Reconnect loop (like win-wasapi's reconnect thread).
                while !s2.load(Ordering::Relaxed) {
                    let pid = process.as_ref().map(|f| f());
                    if pid == Some(None) {
                        std::thread::sleep(std::time::Duration::from_millis(1000));
                        continue;
                    }
                    if let Err(e) = run(&device_id, loopback, pid.flatten(), &s2, &mut sink) {
                        log::warn!("wasapi {device_id}: {e}");
                    }
                    for _ in 0..30 {
                        if s2.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                }
            })
            .expect("spawn wasapi");
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for WasapiCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[windows::core::implement(IActivateAudioInterfaceCompletionHandler)]
struct ActivateDone(std::sync::mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivateDone_Impl {
    fn ActivateCompleted(&self, _op: Option<&IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

/// PROPVARIANT holding a VT_BLOB (layout of the Win32 struct on x64).
#[repr(C)]
struct BlobVariant {
    vt: u16,
    r: [u16; 3],
    size: u32,
    data: *const u8,
    _pad: usize,
}

/// ActivateAudioInterfaceAsync with process loopback params (Windows 10 2004+).
fn activate_process_loopback(pid: u32) -> Result<IAudioClient> {
    let params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    let pv = BlobVariant {
        vt: 65, // VT_BLOB
        r: [0; 3],
        size: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
        data: &params as *const _ as *const u8,
        _pad: 0,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = ActivateDone(tx).into();
    unsafe {
        let op = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&pv as *const BlobVariant as *const windows::core::PROPVARIANT),
            &handler,
        )?;
        let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
        let mut hr = windows::core::HRESULT(0);
        let mut unk: Option<windows::core::IUnknown> = None;
        op.GetActivateResult(&mut hr, &mut unk)?;
        hr.ok()?;
        unk.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?
            .cast()
    }
}

fn run(
    device_id: &str,
    loopback: bool,
    process: Option<u32>,
    stop: &AtomicBool,
    sink: &mut AudioSink,
) -> Result<()> {
    // process loopback has no mix format: request float32 stereo 48 kHz
    let pfmt = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: 2,
        nSamplesPerSec: 48_000,
        nAvgBytesPerSec: 48_000 * 8,
        nBlockAlign: 8,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    let (client, fmt, owned): (IAudioClient, *mut WAVEFORMATEX, bool) = if let Some(pid) = process {
        (
            activate_process_loopback(pid)?,
            &pfmt as *const _ as *mut _,
            false,
        )
    } else {
        let e = enumerator()?;
        let dev = unsafe {
            if device_id.is_empty() || device_id == "default" {
                e.GetDefaultAudioEndpoint(if loopback { eRender } else { eCapture }, eConsole)?
            } else {
                let w: Vec<u16> = device_id.encode_utf16().chain(Some(0)).collect();
                e.GetDevice(PCWSTR(w.as_ptr()))?
            }
        };
        let client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None)? };
        let fmt = unsafe { client.GetMixFormat()? };
        (client, fmt, true)
    };
    let (channels, rate, bits, is_float) = unsafe {
        let f = &*fmt;
        let mut is_float = f.wFormatTag as u32 == WAVE_FORMAT_IEEE_FLOAT;
        if f.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE {
            let ext = &*(fmt as *const WAVEFORMATEXTENSIBLE);
            let sub: GUID = ext.SubFormat;
            is_float = sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
        }
        (
            f.nChannels as usize,
            f.nSamplesPerSec,
            f.wBitsPerSample,
            is_float,
        )
    };
    let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
    if loopback {
        flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
    }
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            if owned { 10_000_000 } else { 2_000_000 },
            0,
            fmt,
            None,
        )?;
        if owned {
            CoTaskMemFree(Some(fmt as _));
        }
    }
    let event = unsafe { CreateEventW(None, false, false, None)? };
    unsafe { client.SetEventHandle(event)? };
    let cap: IAudioCaptureClient = unsafe { client.GetService()? };
    unsafe { client.Start()? };
    log::info!(
        "wasapi: {device_id} {channels}ch {rate}Hz {bits}bit float={is_float} loopback={loopback}"
    );

    let mut planes: Vec<Vec<f32>> = vec![Vec::new(); channels];
    let result = (|| -> Result<()> {
        while !stop.load(Ordering::Relaxed) {
            let w = unsafe { WaitForSingleObject(event, 100) };
            if w != WAIT_OBJECT_0 && !loopback {
                continue;
            }
            loop {
                let n = unsafe { cap.GetNextPacketSize()? };
                if n == 0 {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut fl = 0u32;
                unsafe { cap.GetBuffer(&mut data, &mut frames, &mut fl, None, None)? };
                let now = crate::clock::now_ns();
                let ts = now.saturating_sub(frames as u64 * 1_000_000_000 / rate as u64);
                let silent = fl & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
                for p in planes.iter_mut() {
                    p.clear();
                    p.resize(frames as usize, 0.0);
                }
                if !silent && !data.is_null() {
                    unsafe {
                        for i in 0..frames as usize {
                            for (ch, p) in planes.iter_mut().enumerate() {
                                let idx = i * channels + ch;
                                p[i] = if is_float && bits == 32 {
                                    *(data as *const f32).add(idx)
                                } else if bits == 16 {
                                    *(data as *const i16).add(idx) as f32 / 32768.0
                                } else if bits == 32 {
                                    *(data as *const i32).add(idx) as f32 / 2_147_483_648.0
                                } else {
                                    0.0
                                };
                            }
                        }
                    }
                }
                unsafe { cap.ReleaseBuffer(frames)? };
                let refs: Vec<&[f32]> = planes.iter().map(|p| p.as_slice()).collect();
                sink(ts, rate, &refs);
            }
        }
        Ok(())
    })();
    unsafe {
        let _ = client.Stop();
        let _ = CloseHandle(event);
    }
    let _ = cap.as_raw();
    result
}

pub use obsr_core::audio::Resampler;

/// Audio monitoring output (port of libobs/audio-monitoring/win32/wasapi-output.c).
/// The mixer pushes planar f32 at its rate; a render thread plays it on the
/// default output device. Latency is kept low by dropping excess (> 200 ms).
pub struct WasapiMonitor {
    stop: Arc<AtomicBool>,
    queue: Arc<parking_lot::Mutex<(u32, Vec<std::collections::VecDeque<f32>>)>>,
    thread: Option<JoinHandle<()>>,
    resampler: Option<Resampler>,
    tmp: Vec<Vec<f32>>,
}

impl WasapiMonitor {
    pub fn start(device_id: String) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let queue = Arc::new(parking_lot::Mutex::new((0u32, Vec::new())));
        let (s2, q2) = (stop.clone(), queue.clone());
        let thread = std::thread::Builder::new()
            .name("wasapi: monitor".into())
            .spawn(move || {
                com_init();
                while !s2.load(Ordering::Relaxed) {
                    if let Err(e) = render(&device_id, &s2, &q2) {
                        log::warn!("monitor: {e}");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
            })
            .expect("spawn monitor");
        Self {
            stop,
            queue,
            thread: Some(thread),
            resampler: None,
            tmp: Vec::new(),
        }
    }

    /// Push planar samples at `rate`.
    pub fn push(&mut self, rate: u32, planes: &[&[f32]]) {
        let (dev_rate, dev_ch) = {
            let q = self.queue.lock();
            (q.0, q.1.len())
        };
        if dev_rate == 0 || dev_ch == 0 || planes.is_empty() {
            return;
        }
        let r = self
            .resampler
            .get_or_insert_with(|| Resampler::new(rate, dev_rate, planes.len()));
        if r.rate() != rate {
            *r = Resampler::new(rate, dev_rate, planes.len());
        }
        r.process(planes, &mut self.tmp);
        let mut q = self.queue.lock();
        let max = dev_rate as usize / 5;
        for ch in 0..dev_ch {
            let src = &self.tmp[ch.min(self.tmp.len() - 1)];
            let dst = &mut q.1[ch];
            dst.extend(src.iter().copied());
            if dst.len() > max {
                let over = dst.len() - max;
                dst.drain(..over);
            }
        }
    }
}

impl Drop for WasapiMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn render(
    device_id: &str,
    stop: &AtomicBool,
    queue: &parking_lot::Mutex<(u32, Vec<std::collections::VecDeque<f32>>)>,
) -> Result<()> {
    let e = enumerator()?;
    let dev = unsafe {
        if device_id.is_empty() || device_id == "default" {
            e.GetDefaultAudioEndpoint(eRender, eConsole)?
        } else {
            let w: Vec<u16> = device_id.encode_utf16().chain(Some(0)).collect();
            e.GetDevice(PCWSTR(w.as_ptr()))?
        }
    };
    let client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None)? };
    let fmt = unsafe { client.GetMixFormat()? };
    let (channels, rate, bits, is_float) = unsafe {
        let f = &*fmt;
        let mut is_float = f.wFormatTag as u32 == WAVE_FORMAT_IEEE_FLOAT;
        if f.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE {
            let ext = &*(fmt as *const WAVEFORMATEXTENSIBLE);
            let sub: GUID = ext.SubFormat;
            is_float = sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
        }
        (
            f.nChannels as usize,
            f.nSamplesPerSec,
            f.wBitsPerSample,
            is_float,
        )
    };
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            500_000,
            0,
            fmt,
            None,
        )?;
        CoTaskMemFree(Some(fmt as _));
    }
    let event = unsafe { CreateEventW(None, false, false, None)? };
    unsafe { client.SetEventHandle(event)? };
    let rc: IAudioRenderClient = unsafe { client.GetService()? };
    let buf_frames = unsafe { client.GetBufferSize()? };
    {
        let mut q = queue.lock();
        q.0 = rate;
        q.1 = vec![Default::default(); channels];
    }
    unsafe { client.Start()? };
    let result = (|| -> Result<()> {
        while !stop.load(Ordering::Relaxed) {
            unsafe { WaitForSingleObject(event, 100) };
            let pad = unsafe { client.GetCurrentPadding()? };
            let avail = buf_frames.saturating_sub(pad);
            if avail == 0 {
                continue;
            }
            let data = unsafe { rc.GetBuffer(avail)? };
            let mut q = queue.lock();
            for i in 0..avail as usize {
                for ch in 0..channels {
                    let v = q.1[ch].pop_front().unwrap_or(0.0);
                    let idx = i * channels + ch;
                    unsafe {
                        if is_float && bits == 32 {
                            *(data as *mut f32).add(idx) = v;
                        } else if bits == 16 {
                            *(data as *mut i16).add(idx) = (v.clamp(-1.0, 1.0) * 32767.0) as i16;
                        } else if bits == 32 {
                            *(data as *mut i32).add(idx) =
                                (v.clamp(-1.0, 1.0) as f64 * 2_147_483_647.0) as i32;
                        }
                    }
                }
            }
            drop(q);
            unsafe { rc.ReleaseBuffer(avail, 0)? };
        }
        Ok(())
    })();
    unsafe {
        let _ = client.Stop();
        let _ = CloseHandle(event);
    }
    queue.lock().0 = 0;
    result
}

/// Settings → Audio → "Disable Windows audio ducking" (DisableAudioDucking):
/// opt this process's default-device session out of communications ducking
/// (OBSBasic::DisableAudioDucking).
pub fn set_audio_ducking_disabled(disable: bool) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let dev = enumerator()?.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let mgr: IAudioSessionManager2 = dev.Activate(CLSCTX_ALL, None)?;
        let ctl = mgr.GetAudioSessionControl(None, 0)?;
        let ctl2: IAudioSessionControl2 = ctl.cast()?;
        ctl2.SetDuckingPreference(disable)
    }
}
