//! Raw video output with a frame cache and a delivery thread.
//! Port of libobs/media-io/video-io.c.
//!
//! MEMORY: libobs allocates `cache_size` (6) full raw frames when the video
//! output is opened, whether or not any raw (CPU) consumer exists. With GPU
//! (texture) encoders such as NVENC, nothing ever reads them. obs-rs allocates
//! the cache only while at least one raw input is connected and frees it when
//! the last one disconnects. 1080p NV12: ~18.7 MB saved; 1440p: ~33 MB.

use parking_lot::{Condvar, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

pub const MAX_CACHE_SIZE: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoFormat {
    Nv12,
    I420,
    I444,
    Bgra,
    P010,
    I010,
    P216,
    P416,
}

impl VideoFormat {
    /// (plane count, [(width divisor, height divisor, bytes per sample)])
    fn planes(self, w: u32, h: u32) -> Vec<(u32, u32)> {
        let (w2, h2) = (w.div_ceil(2), h.div_ceil(2));
        match self {
            VideoFormat::Nv12 => vec![(w, h), (w2 * 2, h2)],
            VideoFormat::P010 => vec![(w * 2, h), (w2 * 4, h2)],
            VideoFormat::I420 => vec![(w, h), (w2, h2), (w2, h2)],
            VideoFormat::I444 => vec![(w, h), (w, h), (w, h)],
            VideoFormat::Bgra => vec![(w * 4, h)],
            VideoFormat::I010 => vec![(w * 2, h), (w2 * 2, h2), (w2 * 2, h2)],
            VideoFormat::P216 => vec![(w * 2, h), (w2 * 4, h)],
            VideoFormat::P416 => vec![(w * 2, h), (w * 4, h)],
        }
    }
    pub fn frame_bytes(self, w: u32, h: u32) -> usize {
        self.planes(w, h)
            .iter()
            .map(|(ls, rows)| (*ls as usize) * (*rows as usize))
            .sum()
    }
}

#[derive(Clone, Debug)]
pub struct VideoOutputInfo {
    pub name: String,
    pub format: VideoFormat,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub cache_size: usize,
}

impl VideoOutputInfo {
    pub fn frame_time_ns(&self) -> u64 {
        (1_000_000_000u128 * self.fps_den as u128 / self.fps_num as u128) as u64
    }
}

/// A raw frame. Planes are tightly packed (linesize == plane width in bytes).
#[derive(Clone, Debug)]
pub struct VideoFrame {
    pub data: Vec<Vec<u8>>,
    pub linesize: Vec<u32>,
    pub timestamp: u64,
}

impl VideoFrame {
    pub fn new(format: VideoFormat, w: u32, h: u32) -> Self {
        let planes = format.planes(w, h);
        Self {
            data: planes
                .iter()
                .map(|(ls, rows)| vec![0u8; (*ls * *rows) as usize])
                .collect(),
            linesize: planes.iter().map(|(ls, _)| *ls).collect(),
            timestamp: 0,
        }
    }
}

pub type VideoCallback = Box<dyn FnMut(&VideoFrame) + Send>;

struct Input {
    id: u64,
    divisor: u32,
    counter: u32,
    callback: VideoCallback,
}

struct Slot {
    frame: Mutex<VideoFrame>,
}

struct CacheState {
    slots: Vec<Arc<Slot>>,
    count: Vec<i32>,
    skipped: Vec<i32>,
    available: usize,
    first_added: usize,
    last_added: usize,
    /// pending semaphore count
    sem: usize,
}

struct Inner {
    info: VideoOutputInfo,
    data: Mutex<CacheState>,
    cv: Condvar,
    inputs: Mutex<Vec<Input>>,
    stop: AtomicBool,
    raw_active: AtomicBool,
    skipped_frames: AtomicU64,
    total_frames: AtomicU64,
    next_input_id: AtomicU64,
}

pub struct VideoOutput {
    inner: Arc<Inner>,
    thread: Option<JoinHandle<()>>,
}

/// Handle returned by `lock_frame`; write into `frame()`, then call `unlock()`.
pub struct FrameLock<'a> {
    out: &'a VideoOutput,
    slot: Arc<Slot>,
}

impl FrameLock<'_> {
    pub fn frame(&self) -> parking_lot::MutexGuard<'_, VideoFrame> {
        self.slot.frame.lock()
    }
    /// video_output_unlock_frame
    pub fn unlock(self) {
        let mut d = self.out.inner.data.lock();
        d.available -= 1;
        d.sem += 1;
        self.out.inner.cv.notify_one();
    }
}

impl VideoOutput {
    /// video_output_open
    pub fn open(mut info: VideoOutputInfo) -> Self {
        info.cache_size = info.cache_size.clamp(1, MAX_CACHE_SIZE);
        let inner = Arc::new(Inner {
            info,
            data: Mutex::new(CacheState {
                slots: Vec::new(),
                count: Vec::new(),
                skipped: Vec::new(),
                available: 0,
                first_added: 0,
                last_added: 0,
                sem: 0,
            }),
            cv: Condvar::new(),
            inputs: Mutex::new(Vec::new()),
            stop: AtomicBool::new(false),
            raw_active: AtomicBool::new(false),
            skipped_frames: AtomicU64::new(0),
            total_frames: AtomicU64::new(0),
            next_input_id: AtomicU64::new(1),
        });
        let t = inner.clone();
        let thread = std::thread::Builder::new()
            .name(format!("video-io: {}", t.info.name))
            .spawn(move || video_thread(t))
            .expect("spawn video thread");
        Self {
            inner,
            thread: Some(thread),
        }
    }

    pub fn info(&self) -> &VideoOutputInfo {
        &self.inner.info
    }

    /// True when at least one raw consumer is connected (the compositor only
    /// needs to download frames from the GPU in this case).
    pub fn raw_active(&self) -> bool {
        self.inner.raw_active.load(Ordering::Acquire)
    }

    fn alloc_cache(&self) {
        let i = &self.inner.info;
        let mut d = self.inner.data.lock();
        d.slots = (0..i.cache_size)
            .map(|_| {
                Arc::new(Slot {
                    frame: Mutex::new(VideoFrame::new(i.format, i.width, i.height)),
                })
            })
            .collect();
        d.count = vec![0; i.cache_size];
        d.skipped = vec![0; i.cache_size];
        d.available = i.cache_size;
        d.first_added = 0;
        d.last_added = 0;
        d.sem = 0;
    }

    fn free_cache(&self) {
        let mut d = self.inner.data.lock();
        d.slots = Vec::new();
        d.count = Vec::new();
        d.skipped = Vec::new();
        d.available = 0;
        d.sem = 0;
    }

    /// video_output_connect2 (frame_rate_divisor >= 1). Returns an input id.
    pub fn connect(&self, divisor: u32, callback: VideoCallback) -> u64 {
        let id = self.inner.next_input_id.fetch_add(1, Ordering::Relaxed);
        let mut inputs = self.inner.inputs.lock();
        if inputs.is_empty() {
            self.alloc_cache();
        }
        inputs.push(Input {
            id,
            divisor: divisor.max(1),
            counter: 0,
            callback,
        });
        self.inner.raw_active.store(true, Ordering::Release);
        id
    }

    /// video_output_disconnect
    pub fn disconnect(&self, id: u64) {
        let mut inputs = self.inner.inputs.lock();
        inputs.retain(|i| i.id != id);
        if inputs.is_empty() {
            self.inner.raw_active.store(false, Ordering::Release);
            self.free_cache();
        }
    }

    /// video_output_lock_frame. `count` = how many output intervals this frame covers.
    pub fn lock_frame(&self, count: i32, timestamp: u64) -> Option<FrameLock<'_>> {
        let mut d = self.inner.data.lock();
        if d.slots.is_empty() {
            return None;
        }
        let n = d.slots.len();
        if d.available == 0 {
            let la = d.last_added;
            d.count[la] += count;
            d.skipped[la] += count;
            return None;
        }
        if d.available != n {
            d.last_added = (d.last_added + 1) % n;
        }
        let la = d.last_added;
        d.count[la] = count;
        d.skipped[la] = 0;
        let slot = d.slots[la].clone();
        drop(d);
        slot.frame.lock().timestamp = timestamp;
        Some(FrameLock { out: self, slot })
    }

    pub fn skipped_frames(&self) -> u64 {
        self.inner.skipped_frames.load(Ordering::Relaxed)
    }
    pub fn total_frames(&self) -> u64 {
        self.inner.total_frames.load(Ordering::Relaxed)
    }
    pub fn allocated_bytes(&self) -> usize {
        let d = self.inner.data.lock();
        d.slots.len()
            * self
                .inner
                .info
                .format
                .frame_bytes(self.inner.info.width, self.inner.info.height)
    }
}

impl Drop for VideoOutput {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::Release);
        {
            let mut d = self.inner.data.lock();
            d.sem += 1;
            self.inner.cv.notify_all();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// video_output_cur_frame; returns true when the frame is complete.
fn cur_frame(inner: &Inner) -> bool {
    let (slot, idx) = {
        let d = inner.data.lock();
        if d.slots.is_empty() {
            return true;
        }
        (d.slots[d.first_added].clone(), d.first_added)
    };
    {
        let frame = slot.frame.lock();
        let mut inputs = inner.inputs.lock();
        for input in inputs.iter_mut() {
            let skip = input.counter;
            input.counter += 1;
            if input.counter == input.divisor {
                input.counter = 0;
            }
            if skip != 0 {
                continue;
            }
            (input.callback)(&frame);
        }
    }
    let mut d = inner.data.lock();
    if d.slots.is_empty() {
        return true;
    }
    let ft = inner.info.frame_time_ns();
    slot.frame.lock().timestamp += ft;
    d.count[idx] -= 1;
    let complete = d.count[idx] <= 0;
    if complete {
        let n = d.slots.len();
        d.first_added = (d.first_added + 1) % n;
        d.available += 1;
        if d.available == n {
            d.last_added = d.first_added;
        }
    } else if d.skipped[idx] > 0 {
        d.skipped[idx] -= 1;
        inner.skipped_frames.fetch_add(1, Ordering::Relaxed);
    }
    complete
}

fn video_thread(inner: Arc<Inner>) {
    loop {
        {
            let mut d = inner.data.lock();
            while d.sem == 0 && !inner.stop.load(Ordering::Acquire) {
                inner.cv.wait(&mut d);
            }
            if inner.stop.load(Ordering::Acquire) {
                return;
            }
            d.sem -= 1;
        }
        while !inner.stop.load(Ordering::Acquire) && !cur_frame(&inner) {
            inner.total_frames.fetch_add(1, Ordering::Relaxed);
        }
        inner.total_frames.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn info() -> VideoOutputInfo {
        VideoOutputInfo {
            name: "test".into(),
            format: VideoFormat::Nv12,
            width: 1920,
            height: 1080,
            fps_num: 60,
            fps_den: 1,
            cache_size: 6,
        }
    }

    #[test]
    fn cache_is_lazy() {
        let v = VideoOutput::open(info());
        assert_eq!(v.allocated_bytes(), 0);
        assert!(v.lock_frame(1, 0).is_none());
        let id = v.connect(1, Box::new(|_| {}));
        assert_eq!(v.allocated_bytes(), 6 * 1920 * 1080 * 3 / 2);
        v.disconnect(id);
        assert_eq!(v.allocated_bytes(), 0);
    }

    #[test]
    fn delivers_frames_with_divisor() {
        let v = VideoOutput::open(info());
        let (tx, rx) = mpsc::channel();
        let (tx2, rx2) = mpsc::channel();
        v.connect(1, Box::new(move |f| tx.send(f.timestamp).unwrap()));
        v.connect(2, Box::new(move |f| tx2.send(f.timestamp).unwrap()));
        for i in 0..4u64 {
            let l = v.lock_frame(1, i * 1000).unwrap();
            l.frame().data[0][0] = i as u8;
            l.unlock();
            std::thread::sleep(Duration::from_millis(5));
        }
        let got: Vec<u64> = (0..4)
            .map(|_| rx.recv_timeout(Duration::from_secs(1)).unwrap())
            .collect();
        assert_eq!(got, vec![0, 1000, 2000, 3000]);
        let half: Vec<u64> = (0..2)
            .map(|_| rx2.recv_timeout(Duration::from_secs(1)).unwrap())
            .collect();
        assert_eq!(half, vec![0, 2000]);
    }

    #[test]
    fn duplicated_frame_count() {
        let v = VideoOutput::open(info());
        let (tx, rx) = mpsc::channel();
        v.connect(1, Box::new(move |f| tx.send(f.timestamp).unwrap()));
        let l = v.lock_frame(3, 100).unwrap();
        l.unlock();
        let ft = v.info().frame_time_ns();
        let got: Vec<u64> = (0..3)
            .map(|_| rx.recv_timeout(Duration::from_secs(1)).unwrap())
            .collect();
        assert_eq!(got, vec![100, 100 + ft, 100 + 2 * ft]);
    }
}
