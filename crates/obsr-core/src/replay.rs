//! Replay buffer held in memory (obs-ffmpeg-mux.c replay_buffer /
//! obs-ffmpeg-output replay: encoded packets kept for `max_ms` or
//! `max_bytes`, saved from the first keyframe on request).

use crate::rtmp::{msg, FlvTag};
use std::collections::VecDeque;

pub struct ReplayBuffer {
    pub max_ms: u32,
    pub max_bytes: usize,
    meta: Option<FlvTag>,
    video_config: Option<FlvTag>,
    audio_config: Option<FlvTag>,
    tags: VecDeque<FlvTag>,
    bytes: usize,
}

impl ReplayBuffer {
    /// RecRBTime (s) and RecRBSize (MB).
    pub fn new(seconds: u32, max_mb: u32) -> Self {
        Self {
            max_ms: seconds.max(1) * 1000,
            max_bytes: max_mb.max(1) as usize * 1024 * 1024,
            meta: None,
            video_config: None,
            audio_config: None,
            tags: VecDeque::new(),
            bytes: 0,
        }
    }

    pub fn push(&mut self, t: FlvTag) {
        match t.typ {
            msg::DATA_AMF0 => {
                self.meta = Some(t);
                return;
            }
            msg::VIDEO if t.is_config() => {
                self.video_config = Some(t);
                return;
            }
            msg::AUDIO if t.is_config() => {
                self.audio_config = Some(t);
                return;
            }
            _ => {}
        }
        self.bytes += t.data.len();
        let last = t.ts;
        self.tags.push_back(t);
        // purge_front: drop whole GOPs while over the limits, so the buffer
        // still begins at a keyframe
        while self.over(last) {
            let Some(next_key) = self
                .tags
                .iter()
                .skip(1)
                .position(|t| t.typ == msg::VIDEO && t.frame_type() == 1)
                .map(|p| p + 1)
            else {
                break;
            };
            for t in self.tags.drain(..next_key) {
                self.bytes -= t.data.len();
            }
        }
    }

    fn over(&self, last: u32) -> bool {
        let first = self.tags.front().map(|t| t.ts).unwrap_or(last);
        last.saturating_sub(first) > self.max_ms || self.bytes > self.max_bytes
    }

    pub fn duration_ms(&self) -> u32 {
        match (self.tags.front(), self.tags.back()) {
            (Some(a), Some(b)) => b.ts.saturating_sub(a.ts),
            _ => 0,
        }
    }

    /// Complete FLV of the buffered packets, starting at the first video
    /// keyframe with timestamps rebased to 0.
    pub fn snapshot(&self) -> Option<Vec<u8>> {
        let start = self
            .tags
            .iter()
            .position(|t| t.typ == msg::VIDEO && t.frame_type() == 1)?;
        let base = self.tags[start].ts;
        let mut out = crate::flv::FlvMuxer::file_header();
        for h in [&self.meta, &self.video_config, &self.audio_config]
            .into_iter()
            .flatten()
        {
            let mut h = h.clone();
            h.ts = 0;
            out.extend(crate::flv::tag_bytes(&h));
        }
        for t in self.tags.iter().skip(start) {
            let mut t = t.clone();
            t.ts = t.ts.saturating_sub(base);
            out.extend(crate::flv::tag_bytes(&t));
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(ts: u32, key: bool) -> FlvTag {
        FlvTag {
            typ: msg::VIDEO,
            ts,
            data: vec![if key { 0x17 } else { 0x27 }, 1, 0, 0, 0, 9, 9],
        }
    }

    #[test]
    fn keeps_last_seconds_from_a_keyframe() {
        let mut rb = ReplayBuffer::new(2, 512);
        rb.push(FlvTag {
            typ: msg::VIDEO,
            ts: 0,
            data: vec![0x17, 0, 0, 0, 0, 1],
        });
        for i in 0..100u32 {
            let ts = i * 100; // 10 fps, keyframe every second
            rb.push(v(ts, i % 10 == 0));
            rb.push(FlvTag {
                typ: msg::AUDIO,
                ts,
                data: vec![0xaf, 1, 5],
            });
        }
        assert!(
            rb.duration_ms() <= 2000 && rb.duration_ms() >= 1000,
            "{}",
            rb.duration_ms()
        );
        let flv = rb.snapshot().unwrap();
        let mut r = crate::rtmp::FlvReader::new(&flv[..]);
        let cfg = r.next_tag().unwrap();
        assert!(cfg.is_config());
        let first = r.next_tag().unwrap();
        assert_eq!((first.ts, first.frame_type()), (0, 1));
    }

    #[test]
    fn size_limit() {
        let mut rb = ReplayBuffer::new(1000, 1);
        for i in 0..100u32 {
            let mut t = v(i * 100, i % 5 == 0);
            t.data.resize(100_000, 0);
            rb.push(t);
        }
        assert!(rb.bytes <= 1024 * 1024 + 500_000);
        assert!(rb.snapshot().is_some());
    }
}

/// Stream delay (obs-output-delay.c): packets read from `src` are held in
/// memory and written to `dst` `delay` after they arrived. On end of input
/// the remaining packets are still sent on schedule (OBS' "preserve cutoff
/// point"); `cancel` drops them instead.
pub fn delay_flv(
    src: impl std::io::Read + Send + 'static,
    dst: impl std::io::Write,
    delay: std::time::Duration,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> std::io::Result<()> {
    let mut dst = Some(dst);
    delay_flv_reconnect(src, delay, cancel, move || {
        dst.take()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "output closed"))
    })
}

/// `delay_flv` with OBS' "preserve cutoff point when reconnecting"
/// (DelayPreserve): when writing fails, `open` is called for a new
/// destination and the stream resumes from the tag that failed, after a
/// fresh FLV header and the saved metadata / codec configuration tags.
/// Delayed packets stay queued meanwhile. Ends when `open` fails.
pub fn delay_flv_reconnect<W: std::io::Write>(
    src: impl std::io::Read + Send + 'static,
    delay: std::time::Duration,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    mut open: impl FnMut() -> std::io::Result<W>,
) -> std::io::Result<()> {
    use std::sync::atomic::Ordering;
    use std::time::Instant;
    let (tx, rx) = std::sync::mpsc::channel::<(Instant, FlvTag)>();
    std::thread::Builder::new()
        .name("stream delay: read".into())
        .spawn(move || {
            let mut r = crate::rtmp::FlvReader::new(src);
            while let Ok(t) = r.next_tag() {
                if tx.send((Instant::now(), t)).is_err() {
                    break;
                }
            }
        })?;
    let mut config: Vec<FlvTag> = Vec::new();
    let mut dst = open()?;
    dst.write_all(&crate::flv::FlvMuxer::file_header())?;
    while let Ok((at, t)) = rx.recv() {
        let due = at + delay;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            let now = Instant::now();
            if now >= due {
                break;
            }
            std::thread::sleep((due - now).min(std::time::Duration::from_millis(50)));
        }
        if t.typ == crate::rtmp::msg::DATA_AMF0 || t.is_config() {
            config.retain(|c| !(c.typ == t.typ && (c.typ == crate::rtmp::msg::DATA_AMF0 || c.is_config())));
            config.push(t.clone());
        }
        let mut res = dst.write_all(&crate::flv::tag_bytes(&t)).and_then(|_| dst.flush());
        while res.is_err() {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            dst = open()?;
            res = (|| {
                dst.write_all(&crate::flv::FlvMuxer::file_header())?;
                for c in config.iter().filter(|c| !(c.typ == t.typ && c.data == t.data)) {
                    let mut c = c.clone();
                    c.ts = t.ts;
                    dst.write_all(&crate::flv::tag_bytes(&c))?;
                }
                dst.write_all(&crate::flv::tag_bytes(&t))?;
                dst.flush()
            })();
        }
    }
    Ok(())
}

#[cfg(test)]
mod delay_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn holds_packets_for_the_delay() {
        let (r, mut w) = std::io::pipe().unwrap();
        let (r2, w2) = std::io::pipe().unwrap();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        std::thread::spawn(move || delay_flv(r, w2, Duration::from_millis(400), cancel).unwrap());
        use std::io::Write;
        let t0 = Instant::now();
        w.write_all(&crate::flv::FlvMuxer::file_header()).unwrap();
        w.write_all(&crate::flv::tag_bytes(&FlvTag {
            typ: msg::VIDEO,
            ts: 0,
            data: vec![0x17, 1, 0, 0, 0],
        }))
        .unwrap();
        drop(w);
        let mut rd = crate::rtmp::FlvReader::new(r2);
        let t = rd.next_tag().unwrap();
        assert_eq!(t.frame_type(), 1);
        assert!(
            t0.elapsed() >= Duration::from_millis(380),
            "{:?}",
            t0.elapsed()
        );
    }

    /// DelayPreserve: the first destination fails mid-stream; the second
    /// gets a new header, the saved config tags, then the cut-off tag.
    #[test]
    fn reconnect_resumes_from_cutoff_with_config() {
        use std::io::Write;
        use std::sync::{Arc, Mutex};
        struct Sink(Arc<Mutex<Vec<u8>>>, usize);
        impl Write for Sink {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                let mut v = self.0.lock().unwrap();
                if v.len() + b.len() > self.1 {
                    return Err(std::io::ErrorKind::BrokenPipe.into());
                }
                v.extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let cfg = FlvTag { typ: msg::VIDEO, ts: 0, data: vec![0x17, 0, 0, 0, 0, 9] };
        let f1 = FlvTag { typ: msg::VIDEO, ts: 33, data: vec![0x17, 1, 0, 0, 0, 1] };
        let f2 = FlvTag { typ: msg::VIDEO, ts: 66, data: vec![0x27, 1, 0, 0, 0, 2] };
        let (r, mut w) = std::io::pipe().unwrap();
        let mut input = crate::flv::FlvMuxer::file_header();
        for t in [&cfg, &f1, &f2] {
            input.extend(crate::flv::tag_bytes(t));
        }
        w.write_all(&input).unwrap();
        drop(w);
        // first sink takes the header, config and f1, then breaks
        let first_len = crate::flv::FlvMuxer::file_header().len()
            + crate::flv::tag_bytes(&cfg).len()
            + crate::flv::tag_bytes(&f1).len();
        let bufs: Vec<Arc<Mutex<Vec<u8>>>> = (0..2).map(|_| Arc::new(Mutex::new(Vec::new()))).collect();
        let mut n = 0;
        let b2 = bufs.clone();
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        delay_flv_reconnect(r, Duration::from_millis(1), cancel, move || {
            n += 1;
            match n {
                1 => Ok(Sink(b2[0].clone(), first_len)),
                2 => Ok(Sink(b2[1].clone(), usize::MAX)),
                _ => Err(std::io::ErrorKind::NotConnected.into()),
            }
        })
        .unwrap();
        let second = bufs[1].lock().unwrap().clone();
        let mut rd = crate::rtmp::FlvReader::new(std::io::Cursor::new(second));
        let a = rd.next_tag().unwrap();
        assert!(a.is_config());
        assert_eq!(a.ts, 66);
        let b = rd.next_tag().unwrap();
        assert_eq!(b.data, f2.data);
        assert!(rd.next_tag().is_err());
    }
}
