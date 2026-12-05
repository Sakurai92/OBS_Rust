//! COM side: class factory, IBaseFilter with one capture output pin
//! (IPin + IAMStreamConfig + IKsPropertySet), the streaming thread and
//! DllRegisterServer / DllUnregisterServer.

use crate::convert::{self, Fmt};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::{implement, w, Interface, GUID, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::BITMAPINFOHEADER;
use windows::Win32::Media::DirectShow::*;
use windows::Win32::Media::IReferenceClock;
use windows::Win32::Media::KernelStreaming::{IKsPropertySet, IKsPropertySet_Impl};
use windows::Win32::Media::MediaFoundation::{AM_MEDIA_TYPE, VIDEOINFOHEADER};
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Registry::*;

/// CLSID_OBS_VirtualVideo (same as OBS so clients see the same camera).
pub const CLSID_VCAM: GUID = GUID::from_u128(0xA3FCE0F5_3493_419F_958A_ABA1250EC20B);
pub const NAME: &str = "OBS Virtual Camera";

const MEDIATYPE_VIDEO: GUID = GUID::from_u128(0x73646976_0000_0010_8000_00AA00389B71);
const FORMAT_VIDEOINFO: GUID = GUID::from_u128(0x05589f80_c356_11ce_bf01_00aa0055595a);
const PIN_CATEGORY_CAPTURE: GUID = GUID::from_u128(0xfb6c4281_0353_11d1_905f_0000c0cc16ba);
const AMPROPSETID_PIN: GUID = GUID::from_u128(0x9b00f101_1567_11d1_b3f1_00aa003761c5);
const CLSID_VIDEO_INPUT_CATEGORY: GUID = GUID::from_u128(0x860BB310_5D01_11d0_BD3B_00A0C911CE86);
const CLSID_FILTER_MAPPER2: GUID = GUID::from_u128(0xcda42200_bd88_11d0_bd4e_00a0c911ce86);
const CLSID_MEMORY_ALLOCATOR: GUID = GUID::from_u128(0x1e651cc0_b199_11d0_8212_00c04fc32c45);
const MERIT_DO_NOT_USE: u32 = 0x200000;
const PIN_NAME: &str = "Video";

fn subtype(f: Fmt) -> GUID {
    GUID::from_u128(((f.fourcc() as u128) << 96) | 0x0000_0010_8000_00AA00389B71)
}

static LOCKS: AtomicU32 = AtomicU32::new(0);
static mut MODULE: HMODULE = HMODULE(std::ptr::null_mut());

// ------------------------------------------------------------------ queue

#[repr(C)]
struct QueueHeader {
    write_idx: AtomicU32,
    read_idx: AtomicU32,
    state: AtomicU32,
    offsets: [u32; 3],
    kind: u32,
    cx: u32,
    cy: u32,
    interval: u64,
    reserved: [u32; 8],
}
const STATE_READY: u32 = 2;

/// Reader of OBS' `OBSVirtualCamVideo` queue (video_queue_open / read).
struct Queue {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}
unsafe impl Send for Queue {}

impl Queue {
    fn open() -> Option<Self> {
        unsafe {
            let handle = OpenFileMappingW(FILE_MAP_READ.0, false, w!("OBSVirtualCamVideo")).ok()?;
            let view = MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 0);
            if view.Value.is_null() {
                let _ = CloseHandle(handle);
                return None;
            }
            Some(Self { handle, view })
        }
    }
    fn header(&self) -> &QueueHeader {
        unsafe { &*(self.view.Value as *const QueueHeader) }
    }
    /// (cx, cy, interval) of the running output.
    fn info(&self) -> (u32, u32, u64) {
        let h = self.header();
        (h.cx, h.cy, h.interval)
    }
    fn ready(&self) -> bool {
        self.header().state.load(Ordering::SeqCst) == STATE_READY
    }
    /// The latest NV12 frame.
    fn frame(&self) -> Option<&[u8]> {
        let h = self.header();
        if !self.ready() || h.cx == 0 || h.cy == 0 {
            return None;
        }
        let idx = (h.read_idx.load(Ordering::SeqCst) % 3) as usize;
        let len = h.cx as usize * h.cy as usize * 3 / 2;
        unsafe {
            let p = (self.view.Value as *const u8).add(h.offsets[idx] as usize + 8);
            Some(std::slice::from_raw_parts(p, len))
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.handle);
        }
    }
}

/// Default output format: the running output's, else 1920x1080 @ 30.
fn default_mode() -> (u32, u32, i64) {
    match Queue::open().map(|q| q.info()) {
        Some((cx, cy, iv)) if cx > 0 && cy > 0 => {
            (cx, cy, if iv > 0 { iv as i64 } else { 333_333 })
        }
        _ => (1920, 1080, 333_333),
    }
}

// ------------------------------------------------------------------ media types

#[derive(Clone, Copy, Debug, PartialEq)]
struct Mode {
    fmt: Fmt,
    w: u32,
    h: u32,
    interval: i64,
}

unsafe fn alloc_mt(m: &Mode) -> *mut AM_MEDIA_TYPE {
    let p = CoTaskMemAlloc(std::mem::size_of::<AM_MEDIA_TYPE>()) as *mut AM_MEDIA_TYPE;
    if !p.is_null() {
        std::ptr::write(p, AM_MEDIA_TYPE::default());
        fill_mt(&mut *p, m);
    }
    p
}

unsafe fn fill_mt(mt: &mut AM_MEDIA_TYPE, m: &Mode) {
    let size = m.fmt.size(m.w, m.h) as u32;
    mt.majortype = MEDIATYPE_VIDEO;
    mt.subtype = subtype(m.fmt);
    mt.bFixedSizeSamples = TRUE;
    mt.bTemporalCompression = FALSE;
    mt.lSampleSize = size;
    mt.formattype = FORMAT_VIDEOINFO;
    let n = std::mem::size_of::<VIDEOINFOHEADER>();
    let vih = CoTaskMemAlloc(n) as *mut VIDEOINFOHEADER;
    if vih.is_null() {
        mt.cbFormat = 0;
        mt.pbFormat = std::ptr::null_mut();
        return;
    }
    std::ptr::write_bytes(vih as *mut u8, 0, n);
    let v = &mut *vih;
    v.AvgTimePerFrame = m.interval;
    v.dwBitRate = (size as u64 * 8 * 10_000_000 / m.interval.max(1) as u64) as u32;
    v.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: m.w as i32,
        biHeight: m.h as i32,
        biPlanes: 1,
        biBitCount: m.fmt.bits(),
        biCompression: m.fmt.fourcc(),
        biSizeImage: size,
        ..Default::default()
    };
    mt.cbFormat = n as u32;
    mt.pbFormat = vih as *mut u8;
}

unsafe fn free_mt_contents(mt: &mut AM_MEDIA_TYPE) {
    if !mt.pbFormat.is_null() {
        CoTaskMemFree(Some(mt.pbFormat as _));
        mt.pbFormat = std::ptr::null_mut();
    }
    mt.cbFormat = 0;
    std::mem::ManuallyDrop::drop(&mut mt.pUnk);
}

/// Parse a client's media type into our mode (None = not acceptable).
unsafe fn parse_mt(mt: *const AM_MEDIA_TYPE, base: &Mode) -> Option<Mode> {
    let mt = mt.as_ref()?;
    if mt.majortype != MEDIATYPE_VIDEO && mt.majortype != GUID::zeroed() {
        return None;
    }
    let fmt = Fmt::ALL.into_iter().find(|f| subtype(*f) == mt.subtype);
    if mt.subtype != GUID::zeroed() && fmt.is_none() {
        return None;
    }
    let mut m = Mode {
        fmt: fmt.unwrap_or(base.fmt),
        ..*base
    };
    if mt.formattype == FORMAT_VIDEOINFO
        && !mt.pbFormat.is_null()
        && mt.cbFormat as usize >= std::mem::size_of::<VIDEOINFOHEADER>()
    {
        let v = &*(mt.pbFormat as *const VIDEOINFOHEADER);
        let (w, h) = (v.bmiHeader.biWidth, v.bmiHeader.biHeight.abs());
        if w > 0 && h > 0 {
            if w % 2 != 0 || h % 2 != 0 {
                return None;
            }
            m.w = w as u32;
            m.h = h as u32;
        }
        if v.AvgTimePerFrame > 0 {
            m.interval = v.AvgTimePerFrame;
        }
    }
    Some(m)
}

// ------------------------------------------------------------------ shared state

struct SendPtr<T>(T);
unsafe impl<T> Send for SendPtr<T> {}

struct State {
    state: FILTER_STATE,
    clock: Option<IReferenceClock>,
    /// weak (not AddRef'd), like CBaseFilter::m_pGraph
    graph: *mut c_void,
    name: String,
    mode: Mode,
    peer: Option<IPin>,
    mem: Option<IMemInputPin>,
    alloc: Option<IMemAllocator>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// the filter (strong while in a graph; cleared when removed)
    filter: Option<IBaseFilter>,
    /// our own pin interface (borrowed; the filter owns the pin)
    pin_raw: *mut c_void,
}
unsafe impl Send for State {}

type Shared = Arc<Mutex<State>>;

fn wide_name(s: &str) -> [u16; 128] {
    let mut a = [0u16; 128];
    for (i, c) in s.encode_utf16().take(127).enumerate() {
        a[i] = c;
    }
    a
}

fn co_str(s: &str) -> PWSTR {
    let v: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let p = CoTaskMemAlloc(v.len() * 2) as *mut u16;
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(v.as_ptr(), p, v.len());
        }
        PWSTR(p)
    }
}

// ------------------------------------------------------------------ streaming

fn start_streaming(st: &mut State) {
    if st.thread.is_some() {
        return;
    }
    let (Some(mem), Some(alloc)) = (st.mem.clone(), st.alloc.clone()) else {
        return;
    };
    let stop = Arc::new(AtomicBool::new(false));
    st.stop = stop.clone();
    let mode = st.mode;
    let io = SendPtr((mem, alloc));
    st.thread = std::thread::Builder::new()
        .name("obs-virtualcam".into())
        .spawn(move || {
            let io = io;
            let (mem, alloc) = &io.0;
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let mut queue: Option<Queue> = None;
            let mut n: i64 = 0;
            let t0 = std::time::Instant::now();
            while !stop.load(Ordering::SeqCst) {
                // pace at the negotiated frame interval
                let due = std::time::Duration::from_nanos((n * mode.interval * 100) as u64);
                let el = t0.elapsed();
                if due > el {
                    std::thread::sleep(due - el);
                }
                if queue.as_ref().map(|q| !q.ready()).unwrap_or(true) {
                    queue = Queue::open();
                }
                let mut sample: Option<IMediaSample> = None;
                if unsafe { alloc.GetBuffer(&mut sample, None, None, 0) }.is_err() {
                    break; // decommitted
                }
                let Some(sample) = sample else { break };
                unsafe {
                    let Ok(p) = sample.GetPointer() else { break };
                    let cap = sample.GetSize().max(0) as usize;
                    let size = mode.fmt.size(mode.w, mode.h).min(cap);
                    let dst = std::slice::from_raw_parts_mut(p, size);
                    match queue
                        .as_ref()
                        .and_then(|q| q.frame().map(|f| (q.info(), f)))
                    {
                        Some(((cx, cy, _), f)) => {
                            convert::convert(f, cx, cy, mode.fmt, mode.w, mode.h, dst)
                        }
                        // output not running: black, like the module's placeholder
                        None => convert::black(mode.fmt, mode.w, mode.h, dst),
                    }
                    let _ = sample.SetActualDataLength(size as i32);
                    let (s, e) = (n * mode.interval, (n + 1) * mode.interval);
                    let _ = sample.SetTime(Some(&s), Some(&e));
                    let _ = sample.SetSyncPoint(TRUE);
                    let _ = sample.SetDiscontinuity(if n == 0 { TRUE } else { FALSE });
                    if mem.Receive(&sample).is_err() {
                        break;
                    }
                }
                n += 1;
            }
            unsafe { CoUninitialize() };
        })
        .ok();
}

fn stop_streaming(st: &mut State) {
    st.stop.store(true, Ordering::SeqCst);
    if let Some(a) = &st.alloc {
        unsafe {
            let _ = a.Decommit();
        }
    }
    if let Some(t) = st.thread.take() {
        let _ = t.join();
    }
}

// ------------------------------------------------------------------ pin

#[implement(IPin, IAMStreamConfig, IKsPropertySet)]
struct Pin {
    st: Shared,
}

impl Pin {
    fn modes(&self) -> Vec<Mode> {
        let m = self.st.lock().unwrap().mode;
        Fmt::ALL.into_iter().map(|fmt| Mode { fmt, ..m }).collect()
    }
}

impl IPin_Impl for Pin_Impl {
    fn Connect(
        &self,
        receive: Option<&IPin>,
        pmt: *const AM_MEDIA_TYPE,
    ) -> windows::core::Result<()> {
        let receive = receive.ok_or(windows::core::Error::from(E_POINTER))?;
        let (me, base) = {
            let st = self.st.lock().unwrap();
            if st.peer.is_some() {
                return Err(VFW_E_ALREADY_CONNECTED.into());
            }
            if st.state != State_Stopped {
                return Err(VFW_E_NOT_STOPPED.into());
            }
            (st.pin_raw, st.mode)
        };
        let me = unsafe { IPin::from_raw_borrowed(&me) }
            .cloned()
            .ok_or(windows::core::Error::from(E_UNEXPECTED))?;
        let mut tries: Vec<Mode> = Vec::new();
        if let Some(m) = unsafe { parse_mt(pmt, &base) } {
            tries.push(m);
        }
        if pmt.is_null() || unsafe { (*pmt).subtype } == GUID::zeroed() {
            tries.extend(self.modes());
        }
        for m in tries {
            let mut mt = AM_MEDIA_TYPE::default();
            unsafe { fill_mt(&mut mt, &m) };
            let ok = unsafe { receive.ReceiveConnection(&me, &mt) }.is_ok();
            unsafe { free_mt_contents(&mut mt) };
            if !ok {
                continue;
            }
            // allocator negotiation (CBaseOutputPin::DecideAllocator)
            let r = (|| -> windows::core::Result<()> {
                let mem: IMemInputPin = receive.cast()?;
                let alloc = match unsafe { mem.GetAllocator() } {
                    Ok(a) => a,
                    Err(_) => unsafe {
                        CoCreateInstance(&CLSID_MEMORY_ALLOCATOR, None, CLSCTX_INPROC_SERVER)?
                    },
                };
                let mut req = unsafe { mem.GetAllocatorRequirements() }.unwrap_or_default();
                req.cBuffers = req.cBuffers.max(1);
                req.cbBuffer = req.cbBuffer.max(m.fmt.size(m.w, m.h) as i32);
                req.cbAlign = req.cbAlign.max(1);
                unsafe { alloc.SetProperties(&req)? };
                unsafe { mem.NotifyAllocator(&alloc, FALSE)? };
                let mut st = self.st.lock().unwrap();
                st.mode = m;
                st.peer = Some(receive.clone());
                st.mem = Some(mem);
                st.alloc = Some(alloc);
                Ok(())
            })();
            if r.is_ok() {
                return Ok(());
            }
            unsafe {
                let _ = receive.Disconnect();
            }
        }
        Err(VFW_E_NO_ACCEPTABLE_TYPES.into())
    }

    fn ReceiveConnection(
        &self,
        _: Option<&IPin>,
        _: *const AM_MEDIA_TYPE,
    ) -> windows::core::Result<()> {
        Err(E_UNEXPECTED.into()) // output pin
    }

    fn Disconnect(&self) -> windows::core::Result<()> {
        let mut st = self.st.lock().unwrap();
        if st.state != State_Stopped {
            return Err(VFW_E_NOT_STOPPED.into());
        }
        if st.peer.take().is_none() {
            return Err(windows::core::Error::from(HRESULT(1))); // S_FALSE
        }
        if let Some(a) = st.alloc.take() {
            unsafe {
                let _ = a.Decommit();
            }
        }
        st.mem = None;
        Ok(())
    }

    fn ConnectedTo(&self) -> windows::core::Result<IPin> {
        self.st
            .lock()
            .unwrap()
            .peer
            .clone()
            .ok_or(VFW_E_NOT_CONNECTED.into())
    }

    fn ConnectionMediaType(&self, pmt: *mut AM_MEDIA_TYPE) -> windows::core::Result<()> {
        let st = self.st.lock().unwrap();
        if pmt.is_null() {
            return Err(E_POINTER.into());
        }
        if st.peer.is_none() {
            unsafe { std::ptr::write(pmt, AM_MEDIA_TYPE::default()) };
            return Err(VFW_E_NOT_CONNECTED.into());
        }
        unsafe {
            std::ptr::write(pmt, AM_MEDIA_TYPE::default());
            fill_mt(&mut *pmt, &st.mode);
        }
        Ok(())
    }

    fn QueryPinInfo(&self, pinfo: *mut PIN_INFO) -> windows::core::Result<()> {
        if pinfo.is_null() {
            return Err(E_POINTER.into());
        }
        let f = self.st.lock().unwrap().filter.clone();
        unsafe {
            std::ptr::write(
                pinfo,
                PIN_INFO {
                    pFilter: std::mem::ManuallyDrop::new(f),
                    dir: PINDIR_OUTPUT,
                    achName: wide_name(PIN_NAME),
                },
            )
        };
        Ok(())
    }

    fn QueryDirection(&self) -> windows::core::Result<PIN_DIRECTION> {
        Ok(PINDIR_OUTPUT)
    }

    fn QueryId(&self) -> windows::core::Result<PWSTR> {
        Ok(co_str(PIN_NAME))
    }

    fn QueryAccept(&self, pmt: *const AM_MEDIA_TYPE) -> HRESULT {
        let base = self.st.lock().unwrap().mode;
        match unsafe { parse_mt(pmt, &base) } {
            Some(_) => S_OK,
            None => S_FALSE,
        }
    }

    fn EnumMediaTypes(&self) -> windows::core::Result<IEnumMediaTypes> {
        Ok(EnumTypes {
            modes: self.modes(),
            pos: Mutex::new(0),
        }
        .into())
    }

    fn QueryInternalConnections(
        &self,
        _: *mut Option<IPin>,
        _: *mut u32,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn EndOfStream(&self) -> windows::core::Result<()> {
        Err(E_UNEXPECTED.into())
    }
    fn BeginFlush(&self) -> windows::core::Result<()> {
        Err(E_UNEXPECTED.into())
    }
    fn EndFlush(&self) -> windows::core::Result<()> {
        Err(E_UNEXPECTED.into())
    }
    fn NewSegment(&self, _: i64, _: i64, _: f64) -> windows::core::Result<()> {
        Ok(())
    }
}

impl IAMStreamConfig_Impl for Pin_Impl {
    fn SetFormat(&self, pmt: *const AM_MEDIA_TYPE) -> windows::core::Result<()> {
        let mut st = self.st.lock().unwrap();
        if st.state != State_Stopped {
            return Err(VFW_E_NOT_STOPPED.into());
        }
        let m = unsafe { parse_mt(pmt, &st.mode) }
            .ok_or(windows::core::Error::from(VFW_E_INVALIDMEDIATYPE))?;
        if st.peer.is_some() && m != st.mode {
            return Err(VFW_E_ALREADY_CONNECTED.into());
        }
        st.mode = m;
        Ok(())
    }

    fn GetFormat(&self) -> windows::core::Result<*mut AM_MEDIA_TYPE> {
        let m = self.st.lock().unwrap().mode;
        Ok(unsafe { alloc_mt(&m) })
    }

    fn GetNumberOfCapabilities(
        &self,
        count: *mut i32,
        size: *mut i32,
    ) -> windows::core::Result<()> {
        if count.is_null() || size.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            *count = Fmt::ALL.len() as i32;
            *size = std::mem::size_of::<VIDEO_STREAM_CONFIG_CAPS>() as i32;
        }
        Ok(())
    }

    fn GetStreamCaps(
        &self,
        i: i32,
        ppmt: *mut *mut AM_MEDIA_TYPE,
        pscc: *mut u8,
    ) -> windows::core::Result<()> {
        let modes = self.modes();
        let m = *modes
            .get(i as usize)
            .ok_or(windows::core::Error::from(HRESULT(1)))?;
        if ppmt.is_null() || pscc.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            *ppmt = alloc_mt(&m);
            let sz = SIZE {
                cx: m.w as i32,
                cy: m.h as i32,
            };
            let caps = VIDEO_STREAM_CONFIG_CAPS {
                guid: FORMAT_VIDEOINFO,
                InputSize: sz,
                MinCroppingSize: sz,
                MaxCroppingSize: sz,
                CropGranularityX: 2,
                CropGranularityY: 2,
                CropAlignX: 2,
                CropAlignY: 2,
                MinOutputSize: SIZE { cx: 2, cy: 2 },
                MaxOutputSize: SIZE { cx: 8192, cy: 8192 },
                OutputGranularityX: 2,
                OutputGranularityY: 2,
                MinFrameInterval: 10_000_000 / 240,
                MaxFrameInterval: 10_000_000,
                MinBitsPerSecond: 1,
                MaxBitsPerSecond: i32::MAX,
                ..Default::default()
            };
            std::ptr::write_unaligned(pscc as *mut VIDEO_STREAM_CONFIG_CAPS, caps);
        }
        Ok(())
    }
}

impl IKsPropertySet_Impl for Pin_Impl {
    fn Set(
        &self,
        _: *const GUID,
        _: u32,
        _: *const c_void,
        _: u32,
        _: *const c_void,
        _: u32,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Get(
        &self,
        set: *const GUID,
        id: u32,
        _: *const c_void,
        _: u32,
        data: *mut c_void,
        cb: u32,
        ret: *mut u32,
    ) -> windows::core::Result<()> {
        // AMPROPERTY_PIN_CATEGORY = 0 → PIN_CATEGORY_CAPTURE
        if set.is_null() || unsafe { *set } != AMPROPSETID_PIN || id != 0 {
            return Err(E_PROP_SET_UNSUPPORTED.into());
        }
        unsafe {
            if !ret.is_null() {
                *ret = 16;
            }
            if data.is_null() {
                return Ok(());
            }
            if cb < 16 {
                return Err(E_UNEXPECTED.into());
            }
            std::ptr::write_unaligned(data as *mut GUID, PIN_CATEGORY_CAPTURE);
        }
        Ok(())
    }
    fn QuerySupported(&self, set: *const GUID, id: u32) -> windows::core::Result<u32> {
        if set.is_null() || unsafe { *set } != AMPROPSETID_PIN {
            return Err(E_PROP_SET_UNSUPPORTED.into());
        }
        if id != 0 {
            return Err(E_PROP_ID_UNSUPPORTED.into());
        }
        Ok(1) // KSPROPERTY_SUPPORT_GET
    }
}

const E_PROP_SET_UNSUPPORTED: HRESULT = HRESULT(0x80070492_u32 as i32);
const E_PROP_ID_UNSUPPORTED: HRESULT = HRESULT(0x80070490_u32 as i32);

#[implement(IEnumMediaTypes)]
struct EnumTypes {
    modes: Vec<Mode>,
    pos: Mutex<usize>,
}

impl IEnumMediaTypes_Impl for EnumTypes_Impl {
    fn Next(&self, n: u32, out: *mut *mut AM_MEDIA_TYPE, fetched: *mut u32) -> HRESULT {
        let mut pos = self.pos.lock().unwrap();
        let mut k = 0u32;
        while k < n && *pos < self.modes.len() {
            unsafe { *out.add(k as usize) = alloc_mt(&self.modes[*pos]) };
            *pos += 1;
            k += 1;
        }
        if !fetched.is_null() {
            unsafe { *fetched = k };
        }
        if k == n {
            S_OK
        } else {
            S_FALSE
        }
    }
    fn Skip(&self, n: u32) -> windows::core::Result<()> {
        let mut pos = self.pos.lock().unwrap();
        *pos = (*pos + n as usize).min(self.modes.len());
        Ok(())
    }
    fn Reset(&self) -> windows::core::Result<()> {
        *self.pos.lock().unwrap() = 0;
        Ok(())
    }
    fn Clone(&self) -> windows::core::Result<IEnumMediaTypes> {
        Ok(EnumTypes {
            modes: self.modes.clone(),
            pos: Mutex::new(*self.pos.lock().unwrap()),
        }
        .into())
    }
}

#[implement(IEnumPins)]
struct EnumPins {
    pin: IPin,
    pos: Mutex<usize>,
}

impl IEnumPins_Impl for EnumPins_Impl {
    fn Next(&self, n: u32, out: *mut Option<IPin>, fetched: *mut u32) -> HRESULT {
        let mut pos = self.pos.lock().unwrap();
        let mut k = 0u32;
        if n > 0 && *pos == 0 {
            unsafe { std::ptr::write(out, Some(self.pin.clone())) };
            *pos = 1;
            k = 1;
        }
        if !fetched.is_null() {
            unsafe { *fetched = k };
        }
        if k == n {
            S_OK
        } else {
            S_FALSE
        }
    }
    fn Skip(&self, n: u32) -> windows::core::Result<()> {
        let mut pos = self.pos.lock().unwrap();
        *pos = (*pos + n as usize).min(1);
        Ok(())
    }
    fn Reset(&self) -> windows::core::Result<()> {
        *self.pos.lock().unwrap() = 0;
        Ok(())
    }
    fn Clone(&self) -> windows::core::Result<IEnumPins> {
        Ok(EnumPins {
            pin: self.pin.clone(),
            pos: Mutex::new(*self.pos.lock().unwrap()),
        }
        .into())
    }
}

// ------------------------------------------------------------------ filter

#[implement(IBaseFilter, IAMFilterMiscFlags)]
struct Filter {
    st: Shared,
    pin: IPin,
}

/// Create the filter object (CVCamFilter).
pub fn create_filter() -> IBaseFilter {
    let (w, h, interval) = default_mode();
    let st: Shared = Arc::new(Mutex::new(State {
        state: State_Stopped,
        clock: None,
        graph: std::ptr::null_mut(),
        name: String::new(),
        mode: Mode {
            fmt: Fmt::Nv12,
            w,
            h,
            interval,
        },
        peer: None,
        mem: None,
        alloc: None,
        stop: Arc::new(AtomicBool::new(false)),
        thread: None,
        filter: None,
        pin_raw: std::ptr::null_mut(),
    }));
    let pin: IPin = Pin { st: st.clone() }.into();
    st.lock().unwrap().pin_raw = pin.as_raw();
    let f: IBaseFilter = Filter {
        st: st.clone(),
        pin,
    }
    .into();
    st.lock().unwrap().filter = Some(f.clone());
    f
}

impl windows::Win32::System::Com::IPersist_Impl for Filter_Impl {
    fn GetClassID(&self) -> windows::core::Result<GUID> {
        Ok(CLSID_VCAM)
    }
}

impl IMediaFilter_Impl for Filter_Impl {
    fn Stop(&self) -> windows::core::Result<()> {
        let mut st = self.st.lock().unwrap();
        stop_streaming(&mut st);
        st.state = State_Stopped;
        Ok(())
    }
    fn Pause(&self) -> windows::core::Result<()> {
        let mut st = self.st.lock().unwrap();
        if st.state == State_Stopped {
            if let Some(a) = &st.alloc {
                unsafe { a.Commit()? };
            }
        }
        st.state = State_Paused;
        Ok(())
    }
    fn Run(&self, _tstart: i64) -> windows::core::Result<()> {
        let mut st = self.st.lock().unwrap();
        if st.state == State_Stopped {
            if let Some(a) = &st.alloc {
                unsafe { a.Commit()? };
            }
        }
        st.state = State_Running;
        start_streaming(&mut st);
        Ok(())
    }
    fn GetState(&self, _: u32) -> windows::core::Result<FILTER_STATE> {
        let st = self.st.lock().unwrap();
        // live source: no data while paused
        if st.state == State_Paused {
            return Err(windows::core::Error::from(VFW_S_CANT_CUE));
        }
        Ok(st.state)
    }
    fn SetSyncSource(&self, clock: Option<&IReferenceClock>) -> windows::core::Result<()> {
        self.st.lock().unwrap().clock = clock.cloned();
        Ok(())
    }
    fn GetSyncSource(&self) -> windows::core::Result<IReferenceClock> {
        self.st
            .lock()
            .unwrap()
            .clock
            .clone()
            .ok_or(windows::core::Error::from(HRESULT(1)))
    }
}

impl IBaseFilter_Impl for Filter_Impl {
    fn EnumPins(&self) -> windows::core::Result<IEnumPins> {
        Ok(EnumPins {
            pin: self.pin.clone(),
            pos: Mutex::new(0),
        }
        .into())
    }
    fn FindPin(&self, id: &PCWSTR) -> windows::core::Result<IPin> {
        if unsafe { id.to_string() }.ok().as_deref() == Some(PIN_NAME) {
            Ok(self.pin.clone())
        } else {
            Err(VFW_E_NOT_FOUND.into())
        }
    }
    fn QueryFilterInfo(&self, info: *mut FILTER_INFO) -> windows::core::Result<()> {
        if info.is_null() {
            return Err(E_POINTER.into());
        }
        let st = self.st.lock().unwrap();
        unsafe {
            std::ptr::write(
                info,
                FILTER_INFO {
                    achName: wide_name(&st.name),
                    pGraph: std::mem::ManuallyDrop::new(
                        IFilterGraph::from_raw_borrowed(&st.graph).cloned(),
                    ),
                },
            )
        };
        Ok(())
    }
    fn JoinFilterGraph(
        &self,
        graph: Option<&IFilterGraph>,
        name: &PCWSTR,
    ) -> windows::core::Result<()> {
        let mut st = self.st.lock().unwrap();
        st.graph = graph.map(|g| g.as_raw()).unwrap_or(std::ptr::null_mut());
        st.name = if name.is_null() {
            String::new()
        } else {
            unsafe { name.to_string() }.unwrap_or_default()
        };
        if graph.is_none() {
            // removed from the graph: break the filter <-> pin cycle
            st.filter = None;
        }
        Ok(())
    }
    fn QueryVendorInfo(&self) -> windows::core::Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }
}

impl IAMFilterMiscFlags_Impl for Filter_Impl {
    fn GetMiscFlags(&self) -> u32 {
        AM_FILTER_MISC_FLAGS_IS_SOURCE.0 as u32
    }
}

// ------------------------------------------------------------------ class factory

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Option<&windows::core::IUnknown>,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> windows::core::Result<()> {
        if ppv.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *ppv = std::ptr::null_mut() };
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let f = create_filter();
        unsafe { f.query(riid, ppv).ok() }
    }
    fn LockServer(&self, lock: BOOL) -> windows::core::Result<()> {
        if lock.as_bool() {
            LOCKS.fetch_add(1, Ordering::SeqCst);
        } else {
            LOCKS.fetch_sub(1, Ordering::SeqCst);
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ exports

#[no_mangle]
extern "system" fn DllMain(module: HMODULE, reason: u32, _: *mut c_void) -> BOOL {
    if reason == 1 {
        unsafe { MODULE = module };
    }
    TRUE
}

/// # Safety
/// COM entry point.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || clsid.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();
    if *clsid != CLSID_VCAM {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let f: IClassFactory = Factory.into();
    f.query(riid, ppv)
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    // filters may still be alive in client graphs; stay loaded
    S_FALSE
}

fn module_path() -> String {
    let mut buf = [0u16; 1024];
    let n = unsafe { GetModuleFileNameW(MODULE, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

fn clsid_key() -> String {
    format!("CLSID\\{{{:?}}}", CLSID_VCAM)
}

fn reg_set(root: HKEY, path: &str, name: Option<&str>, value: &str) -> windows::core::Result<()> {
    let p: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let mut k = HKEY::default();
    unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(p.as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut k,
            None,
        )
        .ok()?;
        let v: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let bytes = std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2);
        let n: Vec<u16> = name.unwrap_or("").encode_utf16().chain([0]).collect();
        let r = RegSetValueExW(
            k,
            if name.is_some() {
                PCWSTR(n.as_ptr())
            } else {
                PCWSTR::null()
            },
            0,
            REG_SZ,
            Some(bytes),
        )
        .ok();
        let _ = RegCloseKey(k);
        r
    }
}

fn mapper() -> windows::core::Result<IFilterMapper2> {
    unsafe { CoCreateInstance(&CLSID_FILTER_MAPPER2, None, CLSCTX_INPROC_SERVER) }
}

/// # Safety
/// COM entry point (regsvr32).
#[no_mangle]
pub unsafe extern "system" fn DllRegisterServer() -> HRESULT {
    let r = (|| -> windows::core::Result<()> {
        let key = clsid_key();
        reg_set(HKEY_CLASSES_ROOT, &key, None, NAME)?;
        let inproc = format!("{key}\\InprocServer32");
        reg_set(HKEY_CLASSES_ROOT, &inproc, None, &module_path())?;
        reg_set(HKEY_CLASSES_ROOT, &inproc, Some("ThreadingModel"), "Both")?;
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let types = [REGPINTYPES {
            clsMajorType: &MEDIATYPE_VIDEO,
            clsMinorType: &GUID::zeroed(),
        }];
        let pins = [REGFILTERPINS2 {
            dwFlags: REG_PINFLAG_B_OUTPUT.0 as u32,
            cInstances: 1,
            nMediaTypes: types.len() as u32,
            lpMediaType: types.as_ptr(),
            nMediums: 0,
            lpMedium: std::ptr::null(),
            clsPinCategory: &PIN_CATEGORY_CAPTURE,
        }];
        let rf = REGFILTER2 {
            dwVersion: 2,
            dwMerit: MERIT_DO_NOT_USE,
            Anonymous: REGFILTER2_0 {
                Anonymous2: REGFILTER2_0_1 {
                    cPins2: pins.len() as u32,
                    rgPins2: pins.as_ptr(),
                },
            },
        };
        let name: Vec<u16> = NAME.encode_utf16().chain([0]).collect();
        mapper()?.RegisterFilter(
            &CLSID_VCAM,
            PCWSTR(name.as_ptr()),
            None,
            &CLSID_VIDEO_INPUT_CATEGORY,
            PCWSTR(name.as_ptr()),
            &rf,
        )
    })();
    match r {
        Ok(()) => S_OK,
        Err(e) => e.code(),
    }
}

/// # Safety
/// COM entry point (regsvr32 /u).
#[no_mangle]
pub unsafe extern "system" fn DllUnregisterServer() -> HRESULT {
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let name: Vec<u16> = NAME.encode_utf16().chain([0]).collect();
    if let Ok(m) = mapper() {
        let _ = m.UnregisterFilter(
            &CLSID_VIDEO_INPUT_CATEGORY,
            PCWSTR(name.as_ptr()),
            &CLSID_VCAM,
        );
    }
    let k: Vec<u16> = clsid_key().encode_utf16().chain([0]).collect();
    let _ = RegDeleteTreeW(HKEY_CLASSES_ROOT, PCWSTR(k.as_ptr()));
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_enumerates_capture_pin_and_formats() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let mut p = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_VCAM, &IClassFactory::IID, &mut p),
                S_OK
            );
            let cf = IClassFactory::from_raw(p);
            let f: IBaseFilter = cf.CreateInstance(None).unwrap();
            assert_eq!(f.GetClassID().unwrap(), CLSID_VCAM);
            let misc: IAMFilterMiscFlags = f.cast().unwrap();
            assert_eq!(misc.GetMiscFlags(), AM_FILTER_MISC_FLAGS_IS_SOURCE.0 as u32);
            let en = f.EnumPins().unwrap();
            let mut pins = [None];
            assert_eq!(en.Next(&mut pins, None), S_OK);
            let pin = pins[0].take().unwrap();
            assert_eq!(pin.QueryDirection().unwrap(), PINDIR_OUTPUT);
            let mut info = PIN_INFO::default();
            pin.QueryPinInfo(&mut info).unwrap();
            assert!(info.pFilter.is_some());
            std::mem::ManuallyDrop::drop(&mut info.pFilter);
            let ks: IKsPropertySet = pin.cast().unwrap();
            let mut g = GUID::zeroed();
            let mut n = 0;
            ks.Get(
                &AMPROPSETID_PIN,
                0,
                std::ptr::null(),
                0,
                &mut g as *mut _ as _,
                16,
                &mut n,
            )
            .unwrap();
            assert_eq!(g, PIN_CATEGORY_CAPTURE);
            let cfg: IAMStreamConfig = pin.cast().unwrap();
            let (mut c, mut s) = (0, 0);
            cfg.GetNumberOfCapabilities(&mut c, &mut s).unwrap();
            assert_eq!(c, 3);
            let mut caps = VIDEO_STREAM_CONFIG_CAPS::default();
            let mut mt = std::ptr::null_mut();
            cfg.GetStreamCaps(2, &mut mt, &mut caps as *mut _ as *mut u8)
                .unwrap();
            assert_eq!((*mt).subtype, subtype(Fmt::Yuy2));
            // switch format then read it back
            cfg.SetFormat(mt).unwrap();
            let cur = cfg.GetFormat().unwrap();
            assert_eq!((*cur).subtype, subtype(Fmt::Yuy2));
            free_mt_contents(&mut *mt);
            CoTaskMemFree(Some(mt as _));
            free_mt_contents(&mut *cur);
            CoTaskMemFree(Some(cur as _));
            let em = pin.EnumMediaTypes().unwrap();
            let mut out = [std::ptr::null_mut(); 4];
            let mut got = 0;
            let _ = em.Next(&mut out, Some(&mut got));
            assert_eq!(got, 3);
            for m in out.iter().take(3) {
                free_mt_contents(&mut **m);
                CoTaskMemFree(Some(*m as _));
            }
            assert!(f.FindPin(w!("Video")).is_ok());
            f.JoinFilterGraph(None, PCWSTR::null()).unwrap();
        }
    }

    /// Minimal input pin accepting only YUY2, counting delivered samples.
    #[implement(IPin, IMemInputPin)]
    struct Sink {
        got: Arc<AtomicU32>,
        len: Arc<AtomicU32>,
    }
    impl IPin_Impl for Sink_Impl {
        fn Connect(&self, _: Option<&IPin>, _: *const AM_MEDIA_TYPE) -> windows::core::Result<()> {
            Err(E_UNEXPECTED.into())
        }
        fn ReceiveConnection(
            &self,
            _: Option<&IPin>,
            pmt: *const AM_MEDIA_TYPE,
        ) -> windows::core::Result<()> {
            if unsafe { (*pmt).subtype } == subtype(Fmt::Yuy2) {
                Ok(())
            } else {
                Err(VFW_E_TYPE_NOT_ACCEPTED.into())
            }
        }
        fn Disconnect(&self) -> windows::core::Result<()> {
            Ok(())
        }
        fn ConnectedTo(&self) -> windows::core::Result<IPin> {
            Err(VFW_E_NOT_CONNECTED.into())
        }
        fn ConnectionMediaType(&self, _: *mut AM_MEDIA_TYPE) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn QueryPinInfo(&self, _: *mut PIN_INFO) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn QueryDirection(&self) -> windows::core::Result<PIN_DIRECTION> {
            Ok(PINDIR_INPUT)
        }
        fn QueryId(&self) -> windows::core::Result<PWSTR> {
            Err(E_NOTIMPL.into())
        }
        fn QueryAccept(&self, _: *const AM_MEDIA_TYPE) -> HRESULT {
            S_OK
        }
        fn EnumMediaTypes(&self) -> windows::core::Result<IEnumMediaTypes> {
            Err(E_NOTIMPL.into())
        }
        fn QueryInternalConnections(
            &self,
            _: *mut Option<IPin>,
            _: *mut u32,
        ) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn EndOfStream(&self) -> windows::core::Result<()> {
            Ok(())
        }
        fn BeginFlush(&self) -> windows::core::Result<()> {
            Ok(())
        }
        fn EndFlush(&self) -> windows::core::Result<()> {
            Ok(())
        }
        fn NewSegment(&self, _: i64, _: i64, _: f64) -> windows::core::Result<()> {
            Ok(())
        }
    }
    impl IMemInputPin_Impl for Sink_Impl {
        fn GetAllocator(&self) -> windows::core::Result<IMemAllocator> {
            Err(VFW_E_NO_ALLOCATOR.into())
        }
        fn NotifyAllocator(&self, _: Option<&IMemAllocator>, _: BOOL) -> windows::core::Result<()> {
            Ok(())
        }
        fn GetAllocatorRequirements(&self) -> windows::core::Result<ALLOCATOR_PROPERTIES> {
            Err(E_NOTIMPL.into())
        }
        fn Receive(&self, s: Option<&IMediaSample>) -> windows::core::Result<()> {
            self.len.store(
                unsafe { s.unwrap().GetActualDataLength() } as u32,
                Ordering::SeqCst,
            );
            self.got.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn ReceiveMultiple(
            &self,
            _: *const Option<IMediaSample>,
            _: i32,
        ) -> windows::core::Result<i32> {
            Err(E_NOTIMPL.into())
        }
        fn ReceiveCanBlock(&self) -> windows::core::Result<()> {
            Err(windows::core::Error::from(HRESULT(1)))
        }
    }

    #[test]
    fn streams_negotiated_format_to_a_sink() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let f = create_filter();
            let pin = f.FindPin(w!("Video")).unwrap();
            let cfg: IAMStreamConfig = pin.cast().unwrap();
            // small format so the test is quick
            let m = Mode {
                fmt: Fmt::Nv12,
                w: 64,
                h: 48,
                interval: 100_000,
            };
            let mt = alloc_mt(&m);
            cfg.SetFormat(mt).unwrap();
            free_mt_contents(&mut *mt);
            CoTaskMemFree(Some(mt as _));
            let got = Arc::new(AtomicU32::new(0));
            let len = Arc::new(AtomicU32::new(0));
            let sink: IPin = Sink {
                got: got.clone(),
                len: len.clone(),
            }
            .into();
            // no type given: the filter offers NV12, I420, then YUY2
            pin.Connect(&sink, None).unwrap();
            let mut cur = AM_MEDIA_TYPE::default();
            pin.ConnectionMediaType(&mut cur).unwrap();
            assert_eq!(cur.subtype, subtype(Fmt::Yuy2));
            free_mt_contents(&mut cur);
            f.Pause().unwrap();
            f.Run(0).unwrap();
            let t = std::time::Instant::now();
            while got.load(Ordering::SeqCst) < 5 && t.elapsed().as_secs() < 5 {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            f.Stop().unwrap();
            assert!(got.load(Ordering::SeqCst) >= 5);
            assert_eq!(len.load(Ordering::SeqCst) as usize, Fmt::Yuy2.size(64, 48));
            pin.Disconnect().unwrap();
            f.JoinFilterGraph(None, PCWSTR::null()).unwrap();
        }
    }

    /// After `regsvr32` (CI): the camera is in the video input category.
    #[test]
    fn registered_in_video_input_category() {
        if std::env::var_os("OBSR_VCAM_REGISTERED").is_none() {
            return;
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let f: IBaseFilter = CoCreateInstance(&CLSID_VCAM, None, CLSCTX_INPROC_SERVER).unwrap();
            assert_eq!(f.GetClassID().unwrap(), CLSID_VCAM);
            let de: ICreateDevEnum = CoCreateInstance(
                &GUID::from_u128(0x62BE5D10_60EB_11d0_BD3B_00A0C911CE86),
                None,
                CLSCTX_INPROC_SERVER,
            )
            .unwrap();
            let mut en = None;
            de.CreateClassEnumerator(&CLSID_VIDEO_INPUT_CATEGORY, &mut en, 0)
                .unwrap();
            let en = en.expect("no video input devices");
            let mut found = false;
            loop {
                let mut m = [None];
                if en.Next(&mut m, None) != S_OK {
                    break;
                }
                let Some(m) = m[0].take() else { break };
                if let Ok(f) = m.BindToObject::<_, _, IBaseFilter>(None, None) {
                    found |= f.GetClassID().ok() == Some(CLSID_VCAM);
                }
            }
            assert!(found, "OBS Virtual Camera not enumerated");
        }
    }
}
