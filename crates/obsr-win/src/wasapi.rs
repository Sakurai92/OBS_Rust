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

/// What to capture.
#[derive(Clone, Debug)]
pub enum CaptureSource {
    /// "default" or an endpoint id; loopback = output device.
    Device(String, bool),
    /// Application audio (process loopback, Windows 10 2004+), OBS'
    /// wasapi_process_output_capture. The process tree of `pid`.
    Process(u32),
    /// ASIO driver name and per-output-channel input routes (obs-asio).
    Asio(String, Vec<i32>),
}

impl WasapiCapture {
    /// `device_id` is "default" or an endpoint id (OBS' `device_id` setting).
    pub fn start(device_id: String, loopback: bool, sink: AudioSink) -> Self {
        Self::start_source(CaptureSource::Device(device_id, loopback), sink)
    }

    pub fn start_source(src: CaptureSource, mut sink: AudioSink) -> Self {
        let (device_id, loopback) = match &src {
            CaptureSource::Device(d, l) => (d.clone(), *l),
            CaptureSource::Process(pid) => (format!("process {pid}"), true),
            CaptureSource::Asio(d, _) => (format!("asio {d}"), false),
        };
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
                    let r = match &src {
                        CaptureSource::Device(..) => run(&device_id, loopback, &s2, &mut sink),
                        CaptureSource::Process(pid) => run_process(*pid, &s2, &mut sink),
                        CaptureSource::Asio(driver, routes) => {
                            com_init();
                            // the driver calls back on its own thread; this one just waits
                            let sink = std::mem::replace(&mut sink, Box::new(|_, _, _| {}));
                            match crate::asio::AsioCapture::start(
                                driver,
                                routes.clone(),
                                routes.len(),
                                sink,
                            ) {
                                Ok(cap) => {
                                    while !s2.load(Ordering::Relaxed) {
                                        std::thread::sleep(std::time::Duration::from_millis(50));
                                    }
                                    drop(cap);
                                    return;
                                }
                                Err(e) => {
                                    Err(windows::core::Error::new(windows::core::HRESULT(-1), e))
                                }
                            }
                        }
                    };
                    if let Err(e) = r {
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
struct ActivateHandler {
    event: windows::Win32::Foundation::HANDLE,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivateHandler_Impl {
    fn ActivateCompleted(&self, _op: Option<&IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        unsafe { windows::Win32::System::Threading::SetEvent(self.event)? };
        Ok(())
    }
}

/// Process loopback client (win-wasapi's process capture path).
fn process_client(pid: u32) -> Result<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        ..Default::default()
    };
    params.Anonymous.ProcessLoopbackParams = AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
        TargetProcessId: pid,
        ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    };
    // a raw VT_BLOB PROPVARIANT: the windows_core wrapper would free the blob
    let mut raw: windows_core::imp::PROPVARIANT = unsafe { std::mem::zeroed() };
    raw.Anonymous.Anonymous.vt = 65; // VT_BLOB
    raw.Anonymous.Anonymous.Anonymous.blob = windows_core::imp::BLOB {
        cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
        pBlobData: &mut params as *mut _ as *mut u8,
    };
    let event = unsafe { CreateEventW(None, false, false, None)? };
    let handler: IActivateAudioInterfaceCompletionHandler = ActivateHandler { event }.into();
    let op = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&raw as *const _ as *const windows_core::PROPVARIANT),
            &handler,
        )?
    };
    unsafe {
        WaitForSingleObject(event, 5000);
        let _ = CloseHandle(event);
    }
    let mut hr = windows::core::HRESULT(0);
    let mut unk = None;
    unsafe { op.GetActivateResult(&mut hr, &mut unk)? };
    hr.ok()?;
    unk.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?
        .cast()
}

fn run_process(pid: u32, stop: &AtomicBool, sink: &mut AudioSink) -> Result<()> {
    let client = process_client(pid)?;
    // process loopback has no mix format: ask for float stereo 48 kHz
    let fmt = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
        nChannels: 2,
        nSamplesPerSec: 48_000,
        nAvgBytesPerSec: 48_000 * 8,
        nBlockAlign: 8,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
            200_000,
            0,
            &fmt,
            None,
        )?;
    }
    log::info!("wasapi: application audio, process {pid}");
    capture_loop(client, 2, 48_000, 32, true, true, stop, sink)
}

fn run(device_id: &str, loopback: bool, stop: &AtomicBool, sink: &mut AudioSink) -> Result<()> {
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
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 10_000_000, 0, fmt, None)?;
        CoTaskMemFree(Some(fmt as _));
    }
    log::info!(
        "wasapi: {device_id} {channels}ch {rate}Hz {bits}bit float={is_float} loopback={loopback}"
    );
    capture_loop(client, channels, rate, bits, is_float, loopback, stop, sink)
}

#[allow(clippy::too_many_arguments)]
fn capture_loop(
    client: IAudioClient,
    channels: usize,
    rate: u32,
    bits: u16,
    is_float: bool,
    loopback: bool,
    stop: &AtomicBool,
    sink: &mut AudioSink,
) -> Result<()> {
    let event = unsafe { CreateEventW(None, false, false, None)? };
    unsafe { client.SetEventHandle(event)? };
    let cap: IAudioCaptureClient = unsafe { client.GetService()? };
    unsafe { client.Start()? };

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

// ------------------------------------------------------------------ monitoring

struct RenderShared {
    buf: parking_lot::Mutex<std::collections::VecDeque<f32>>,
    /// (device channels, device rate), set by the render thread
    format: parking_lot::Mutex<Option<(usize, u32)>>,
    resampler: parking_lot::Mutex<Option<Resampler>>,
}

/// Audio monitoring output (port of libobs/audio-monitoring/win32/wasapi-output.c).
pub struct WasapiRender {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    shared: Arc<RenderShared>,
}

/// DisableAudioDucking (default on in OBS).
pub static DISABLE_DUCKING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

impl WasapiRender {
    /// `device_id`: "default" or an endpoint id (OBS' MonitoringDeviceId).
    pub fn start(device_id: String) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(RenderShared {
            buf: parking_lot::Mutex::new(std::collections::VecDeque::new()),
            format: parking_lot::Mutex::new(None),
            resampler: parking_lot::Mutex::new(None),
        });
        let (s2, sh2) = (stop.clone(), shared.clone());
        let thread = std::thread::Builder::new()
            .name("wasapi: monitor".into())
            .spawn(move || {
                com_init();
                if let Err(e) = render_loop(&device_id, &s2, &sh2) {
                    log::warn!("monitoring {device_id}: {e}");
                }
            })
            .expect("spawn monitor");
        Self {
            stop,
            thread: Some(thread),
            shared,
        }
    }

    /// Queue one mixer tick (planar, `channels` planes of equal length).
    pub fn push(&self, planar: &[f32], channels: usize, rate: u32) {
        let Some((dch, drate)) = *self.shared.format.lock() else {
            return;
        };
        let frames = planar.len() / channels.max(1);
        let planes: Vec<&[f32]> = (0..channels)
            .map(|c| &planar[c * frames..(c + 1) * frames])
            .collect();
        let mut out = Vec::new();
        {
            let mut r = self.shared.resampler.lock();
            let r = r.get_or_insert_with(|| Resampler::new(rate, drate, channels));
            r.process(&planes, &mut out);
        }
        let n = out.first().map(|p| p.len()).unwrap_or(0);
        let mut buf = self.shared.buf.lock();
        for i in 0..n {
            for c in 0..dch {
                buf.push_back(if channels == 1 {
                    out[0][i]
                } else if c < channels {
                    out[c][i]
                } else {
                    0.0
                });
            }
        }
        // keep latency bounded (~200 ms)
        let max = (drate as usize / 5) * dch;
        if buf.len() > max {
            let drop = buf.len() - max;
            buf.drain(..drop);
        }
    }
}

impl Drop for WasapiRender {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn render_loop(device_id: &str, stop: &AtomicBool, sh: &RenderShared) -> Result<()> {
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
    let (channels, rate, bits) = unsafe {
        (
            (*fmt).nChannels as usize,
            (*fmt).nSamplesPerSec,
            (*fmt).wBitsPerSample,
        )
    };
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            1_000_000,
            0,
            fmt,
            None,
        )?;
        CoTaskMemFree(Some(fmt as _));
    }
    let event = unsafe { CreateEventW(None, false, false, None)? };
    unsafe { client.SetEventHandle(event)? };
    let render: IAudioRenderClient = unsafe { client.GetService()? };
    // Settings → Audio → "Windows のオーディオダッキングを無効にする" (DisableAudioDucking):
    // opt this session out of communications ducking, like OBS
    if DISABLE_DUCKING.load(std::sync::atomic::Ordering::Relaxed) {
        unsafe {
            if let Ok(ctl) = client.GetService::<IAudioSessionControl>() {
                if let Ok(c2) = ctl.cast::<IAudioSessionControl2>() {
                    let _ = c2.SetDuckingPreference(true);
                }
            }
        }
    }
    let size = unsafe { client.GetBufferSize()? };
    *sh.format.lock() = Some((channels, rate));
    unsafe { client.Start()? };
    while !stop.load(Ordering::Relaxed) {
        unsafe { WaitForSingleObject(event, 100) };
        let padding = unsafe { client.GetCurrentPadding()? };
        let avail = size - padding;
        if avail == 0 {
            continue;
        }
        let data = unsafe { render.GetBuffer(avail)? };
        let mut buf = sh.buf.lock();
        let n = avail as usize * channels;
        unsafe {
            for i in 0..n {
                let v = buf.pop_front().unwrap_or(0.0);
                if bits == 32 {
                    *(data as *mut f32).add(i) = v;
                } else {
                    *(data as *mut i16).add(i) = (v.clamp(-1.0, 1.0) * 32767.0) as i16;
                }
            }
        }
        drop(buf);
        unsafe { render.ReleaseBuffer(avail, 0)? };
    }
    unsafe {
        let _ = client.Stop();
        let _ = CloseHandle(event);
    }
    Ok(())
}
