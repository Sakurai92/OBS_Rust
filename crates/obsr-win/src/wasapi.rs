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

impl WasapiCapture {
    /// `device_id` is "default" or an endpoint id (OBS' `device_id` setting).
    pub fn start(device_id: String, loopback: bool, mut sink: AudioSink) -> Self {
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
                    if let Err(e) = run(&device_id, loopback, &s2, &mut sink) {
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
