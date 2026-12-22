//! In-process encode path (libobs model): Media Foundation H.264/AAC encoders
//! -> FLV mux -> own RTMP client (rtmp-stream.c) or an ffmpeg `-c copy`
//! muxer process for files (obs-ffmpeg-mux).

use crate::ffmpeg_out::{OutputConfig, Target, VideoEncoder};
use crate::mf_encode::{AacEncoder, H264Encoder, H264Settings};
use obsr_core::audio::AUDIO_OUTPUT_FRAMES;
use obsr_core::flv::{tag_bytes, FlvMeta, FlvMuxer, VideoCodec};
use obsr_core::video_io::VideoFormat;
use parking_lot::Mutex;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// D3D11 objects are free-threaded; the wrapper lets them cross threads.
pub struct Gpu<T>(pub T);
unsafe impl<T> Send for Gpu<T> {}
unsafe impl<T> Sync for Gpu<T> {}

/// Texture pool size: frames queued to / held by the encoder.
const POOL: usize = 8;

/// Renderer -> encoder hand-off for texture encoding (libobs
/// obs_encoder gpu_encode_thread with its NV12 texture queue).
pub struct GpuFeed {
    pub width: u32,
    pub height: u32,
    p010: bool,
    pool: Mutex<
        Vec<
            Gpu<(
                ID3D11Texture2D,
                ID3D11RenderTargetView,
                ID3D11RenderTargetView,
            )>,
        >,
    >,
    next: AtomicUsize,
    tx: Mutex<Option<mpsc::SyncSender<Gpu<ID3D11Texture2D>>>>,
    pub closed: AtomicBool,
    pub paused: AtomicBool,
    pub frames: AtomicU64,
    pub dropped: AtomicU64,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl GpuFeed {
    /// Starts the encode thread feeding `native`.
    pub fn start(
        native: Arc<Mutex<Native>>,
        width: u32,
        height: u32,
        p010: bool,
        on_error: Box<dyn Fn(String) + Send>,
    ) -> Arc<Self> {
        Self::start_consumer(
            Box::new(move |t| {
                let r = native.lock().video_texture(t);
                if let Err(e) = &r {
                    on_error(e.clone());
                }
                r
            }),
            width,
            height,
            p010,
        )
    }

    /// Feed with any consumer running on the encode thread.
    pub fn start_consumer(
        mut consume: Box<dyn FnMut(&ID3D11Texture2D) -> Result<(), String> + Send>,
        width: u32,
        height: u32,
        p010: bool,
    ) -> Arc<Self> {
        let (tx, rx) = mpsc::sync_channel::<Gpu<ID3D11Texture2D>>(POOL - 2);
        let feed = Arc::new(Self {
            width,
            height,
            p010,
            pool: Mutex::new(Vec::new()),
            next: AtomicUsize::new(0),
            tx: Mutex::new(Some(tx)),
            closed: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            thread: Mutex::new(None),
        });
        let t = std::thread::Builder::new()
            .name("gpu encode".into())
            .spawn(move || {
                while let Ok(t) = rx.recv() {
                    if consume(&t.0).is_err() {
                        break;
                    }
                }
            })
            .ok();
        *feed.thread.lock() = t;
        feed
    }

    fn slot(&self, dev: &crate::d3d::Device) -> windows::core::Result<usize> {
        let mut pool = self.pool.lock();
        if pool.is_empty() {
            let (fmt, yf, uvf) = if self.p010 {
                (
                    DXGI_FORMAT_P010,
                    DXGI_FORMAT_R16_UNORM,
                    DXGI_FORMAT_R16G16_UNORM,
                )
            } else {
                (
                    DXGI_FORMAT_NV12,
                    DXGI_FORMAT_R8_UNORM,
                    DXGI_FORMAT_R8G8_UNORM,
                )
            };
            for _ in 0..POOL {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: self.width,
                    Height: self.height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: fmt,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..Default::default()
                };
                let mut tex = None;
                unsafe { dev.device.CreateTexture2D(&desc, None, Some(&mut tex))? };
                let tex = tex.unwrap();
                let view = |f: DXGI_FORMAT| -> windows::core::Result<ID3D11RenderTargetView> {
                    let d = D3D11_RENDER_TARGET_VIEW_DESC {
                        Format: f,
                        ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                        ..Default::default()
                    };
                    let mut v = None;
                    unsafe {
                        dev.device
                            .CreateRenderTargetView(&tex, Some(&d), Some(&mut v))?
                    };
                    Ok(v.unwrap())
                };
                let (y, uv) = (view(yf)?, view(uvf)?);
                pool.push(Gpu((tex, y, uv)));
            }
        }
        Ok(self.next.fetch_add(1, Ordering::Relaxed) % POOL)
    }

    /// Graphics thread: convert the canvas into the next pool texture and
    /// queue it for the encoder (dropped when the encoder is behind).
    pub fn submit(&self, comp: &mut crate::compositor::Compositor, dev: &crate::d3d::Device) {
        if self.closed.load(Ordering::Relaxed) || self.paused.load(Ordering::Relaxed) {
            return;
        }
        let i = match self.slot(dev) {
            Ok(i) => i,
            Err(e) => {
                log::warn!("gpu encode texture: {e}");
                self.closed.store(true, Ordering::Relaxed);
                return;
            }
        };
        let (tex, y, uv) = {
            let p = self.pool.lock();
            let g = &p[i].0;
            (g.0.clone(), g.1.clone(), g.2.clone())
        };
        comp.convert_into(&y, &uv, self.width, self.height);
        unsafe { dev.context.Flush() };
        let tx = self.tx.lock();
        let Some(tx) = tx.as_ref() else { return };
        match tx.try_send(Gpu(tex)) {
            Ok(()) => {
                self.frames.fetch_add(1, Ordering::Relaxed);
            }
            Err(_) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Stop feeding; waits for queued frames to be encoded.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        *self.tx.lock() = None;
        if let Some(t) = self.thread.lock().take() {
            let _ = t.join();
        }
    }
}

pub struct Native {
    venc: H264Encoder,
    aenc: AacEncoder,
    mux: FlvMuxer,
    sink: Option<Box<dyn Write + Send>>,
    frame: i64,
    frame_ms: f64,
    buf: Vec<u8>,
    pcm: Vec<i16>,
    channels: usize,
    pub bytes: u64,
    /// frames arrive as textures (GpuFeed) instead of `video()`
    pub texture: bool,
    /// stream outputs carry captions (obs_output_output_caption_text2)
    captions: bool,
    hevc: bool,
    /// pts (100 ns) at which the shown caption is erased
    caption_clear_at: Option<i64>,
    /// current video bitrate (dynamic bitrate)
    kbps: u32,
    /// multitrack: (source frame size, track 0 size) when track 0 is scaled
    main_scale: Option<((u32, u32), (u32, u32))>,
    /// multitrack video tracks 1.. (Enhanced RTMP trackId)
    extra: Vec<ExtraTrack>,
    /// frame rate divisor of track 0
    main_div: u32,
    /// size of the frames handed to `video()`
    src: (u32, u32),
    /// multitrack stream dump (MultitrackVideoStreamDumpEnabled)
    dump: Option<std::fs::File>,
}

/// Where the next multitrack stream is also written as FLV.
pub static DUMP: parking_lot::Mutex<Option<std::path::PathBuf>> = parking_lot::Mutex::new(None);

struct ExtraTrack {
    enc: H264Encoder,
    mux: FlvMuxer,
    width: u32,
    height: u32,
    div: u32,
    frame: i64,
}

/// Captions waiting for the next video packet of the stream output.
static CAPTIONS: parking_lot::Mutex<Vec<String>> = parking_lot::Mutex::new(Vec::new());
/// libobs' default caption duration (obs_output_output_caption_text1).
const CAPTION_SECS: i64 = 2;

pub fn queue_caption(text: &str) {
    CAPTIONS.lock().push(text.to_string());
}

/// Whether this config can use the in-process encoders.
pub fn eligible(cfg: &OutputConfig) -> bool {
    let Some((codec, _)) = codec_of(cfg) else {
        return false;
    };
    // constant-quality recordings use the ffmpeg encoders
    let hw = cfg.quality.is_none();
    let target = match &cfg.target {
        Target::Stream { url } | Target::DelayedStream { url, .. } => {
            crate::ffmpeg_out::is_rtmp(url)
        }
        Target::Replay { .. } => true,
        Target::File { format, .. } => {
            matches!(
                format.as_str(),
                "mp4" | "mkv" | "mov" | "flv" | "ts" | "mpegts" | "hybrid_mp4" | "fragmented_mp4"
            )
        }
        _ => false,
    };
    let fmt_ok = match codec {
        VideoCodec::H264 => cfg.color.format == VideoFormat::Nv12,
        VideoCodec::Hevc => matches!(cfg.color.format, VideoFormat::Nv12 | VideoFormat::P010),
    };
    // encoder options the Media Foundation path cannot express go to ffmpeg
    let tuning_ok = cfg.tuning.as_ref().is_none_or(|t| {
        t.rate_control == "CBR" && t.preset.is_empty() && t.profile.is_empty() && t.bframes < 0 && t.opts.is_empty()
    });
    hw && target
        && tuning_ok
        && cfg.tracks().len() == 1
        && cfg.custom.is_none()
        && cfg.rescale.is_none()
        && fmt_ok
        && (1..=2).contains(&cfg.channels)
        && std::env::var_os("OBSR_FFMPEG_ENCODE").is_none()
}

/// Codec and bit depth for the configured encoder (hardware MFTs only).
fn codec_of(cfg: &OutputConfig) -> Option<(VideoCodec, u8)> {
    let codec = match cfg.encoder {
        VideoEncoder::NvencH264 | VideoEncoder::QsvH264 | VideoEncoder::AmfH264 => VideoCodec::H264,
        VideoEncoder::NvencHevc => VideoCodec::Hevc,
        _ => return None,
    };
    let depth = if cfg.color.format == VideoFormat::P010 {
        10
    } else {
        8
    };
    Some((codec, depth))
}

impl Native {
    /// `gpu`: the renderer's device for texture encoding; falls back to
    /// system-memory frames when the encoder cannot take textures.
    pub fn new(
        cfg: &OutputConfig,
        sink: Box<dyn Write + Send>,
        gpu: Option<&crate::d3d::Device>,
    ) -> Result<Self, String> {
        let (codec, depth) = codec_of(cfg).ok_or("codec")?;
        let mut texture = false;
        let mut venc = None;
        // multitrack: track 0 may differ from the output size and every
        // track is scaled on the CPU from system-memory frames
        let multi = !cfg.multitrack.is_empty();
        let (enc_w, enc_h, enc_kbps, enc_keyint) = match cfg.multitrack.first() {
            Some(t) => (t.width, t.height, t.kbps, t.keyint_sec.max(1)),
            None => (cfg.width, cfg.height, cfg.video_bitrate_kbps, cfg.keyint_sec()),
        };
        let fps_of = |div: u32| (cfg.fps_num, cfg.fps_den.max(1) * div.max(1));
        let main_div = cfg.multitrack.first().map(|t| t.fps_div.max(1)).unwrap_or(1);
        let (fnum, fden) = fps_of(main_div);
        let gpu = if multi { None } else { gpu };
        if let Some(dev) = gpu {
            match crate::mf_encode::device_manager(&dev.device).and_then(|m| {
                H264Encoder::new(&H264Settings {
                    codec,
                    ten_bit: depth == 10,
                    color: cfg.color.space,
                    full_range: cfg.color.full_range,
                    width: enc_w,
                    height: enc_h,
                    fps_num: fnum,
                    fps_den: fden,
                    kbps: enc_kbps,
                    keyint_sec: enc_keyint,
                    hardware: true,
                    d3d: Some(m),
                })
            }) {
                Ok(e) if e.hardware => {
                    texture = true;
                    venc = Some(e);
                }
                Ok(_) => {}
                Err(e) => log::info!("texture encoding unavailable ({e}); using system memory"),
            }
        }
        let venc = match venc {
            Some(v) => v,
            None => H264Encoder::new(&H264Settings {
                codec,
                ten_bit: depth == 10,
                color: cfg.color.space,
                full_range: cfg.color.full_range,
                width: enc_w,
                height: enc_h,
                fps_num: fnum,
                fps_den: fden,
                kbps: enc_kbps,
                keyint_sec: enc_keyint,
                hardware: true,
                d3d: None,
            })
            .map_err(|e| format!("{codec:?} mft: {e}"))?,
        };
        if !venc.hardware {
            return Err(format!("no hardware {codec:?} MFT"));
        }
        let aenc = AacEncoder::new(cfg.sample_rate, cfg.channels as u32, cfg.tracks()[0].1)
            .map_err(|e| format!("aac mft: {e}"))?;
        let fps = cfg.fps_num as f64 / cfg.fps_den.max(1) as f64;
        let meta = |w: u32, h: u32, div: u32, kbps: u32| FlvMeta {
            codec,
            bit_depth: depth,
            width: w,
            height: h,
            fps: fps / div.max(1) as f64,
            video_kbps: kbps,
            audio_kbps: cfg.tracks()[0].1,
            sample_rate: cfg.sample_rate,
            channels: cfg.channels as u32,
        };
        let mut extra = Vec::new();
        for (i, t) in cfg.multitrack.iter().enumerate().skip(1) {
            let (n, d) = fps_of(t.fps_div);
            let enc = H264Encoder::new(&H264Settings {
                codec,
                ten_bit: depth == 10,
                color: cfg.color.space,
                full_range: cfg.color.full_range,
                width: t.width,
                height: t.height,
                fps_num: n,
                fps_den: d,
                kbps: t.kbps,
                keyint_sec: t.keyint_sec.max(1),
                hardware: true,
                d3d: None,
            })
            .map_err(|e| format!("track {i}: {e}"))?;
            extra.push(ExtraTrack {
                enc,
                mux: FlvMuxer::track(meta(t.width, t.height, t.fps_div, t.kbps), i as u8, 0),
                width: t.width,
                height: t.height,
                div: t.fps_div.max(1),
                frame: 0,
            });
        }
        let mux = FlvMuxer::new(FlvMeta {
            codec,
            bit_depth: depth,
            width: enc_w,
            height: enc_h,
            fps: fps / main_div as f64,
            video_kbps: enc_kbps,
            audio_kbps: cfg.tracks()[0].1,
            sample_rate: cfg.sample_rate,
            channels: cfg.channels as u32,
        });
        let mut me = Self {
            venc,
            aenc,
            mux,
            sink: Some(sink),
            frame: 0,
            frame_ms: 1000.0 / fps,
            buf: Vec::new(),
            pcm: Vec::new(),
            channels: cfg.channels,
            bytes: 0,
            texture,
            captions: matches!(
                cfg.target,
                Target::Stream { .. } | Target::DelayedStream { .. }
            ),
            hevc: matches!(codec, VideoCodec::Hevc),
            caption_clear_at: None,
            kbps: enc_kbps,
            main_scale: ((enc_w, enc_h) != (cfg.width, cfg.height)).then_some(((cfg.width, cfg.height), (enc_w, enc_h))),
            extra,
            main_div,
            src: (cfg.width, cfg.height),
            dump: None,
        };
        if !me.extra.is_empty() {
            if let Some(path) = DUMP.lock().take() {
                match std::fs::File::create(&path) {
                    Ok(f) => {
                        log::info!("multitrack stream dump: {}", path.display());
                        me.dump = Some(f);
                    }
                    Err(e) => log::warn!("multitrack stream dump {}: {e}", path.display()),
                }
            }
        }
        // the stream's time base starts at 0 ms for every track
        me.mux = FlvMuxer::track(meta(enc_w, enc_h, main_div, enc_kbps), 0, 0);
        if me.captions {
            obsr_core::rtmp::dbr::start(cfg.video_bitrate_kbps);
        }
        if me.captions {
            CAPTIONS.lock().clear();
        }
        let mut head = FlvMuxer::file_header();
        head.extend(tag_bytes(&me.mux.metadata()));
        me.write(&head)?;
        Ok(me)
    }

    pub fn encoder_name(&self) -> &str {
        &self.venc.name
    }

    fn write(&mut self, b: &[u8]) -> Result<(), String> {
        let Some(s) = self.sink.as_mut() else {
            return Err("closed".into());
        };
        s.write_all(b).map_err(|e| e.to_string())?;
        if let Some(d) = self.dump.as_mut() {
            if d.write_all(b).is_err() {
                self.dump = None;
            }
        }
        self.bytes += b.len() as u64;
        Ok(())
    }

    fn emit(&mut self, tags: Vec<obsr_core::rtmp::FlvTag>) -> Result<(), String> {
        for t in tags {
            let b = tag_bytes(&t);
            self.write(&b)?;
        }
        Ok(())
    }

    fn video_packets(&mut self, p: Vec<crate::mf_encode::Packet>) -> Result<(), String> {
        for mut p in p {
            if self.captions {
                let pending = std::mem::take(&mut *CAPTIONS.lock());
                let mut cc = Vec::new();
                if let Some(t) = pending.last() {
                    cc = obsr_core::caption::popon(t);
                    self.caption_clear_at = Some(p.pts + CAPTION_SECS * 10_000_000);
                } else if self.caption_clear_at.is_some_and(|t| p.pts >= t) {
                    cc = obsr_core::caption::clear();
                    self.caption_clear_at = None;
                }
                if !cc.is_empty() {
                    let sei = obsr_core::caption::sei_nals(&cc, self.hevc);
                    p.data = obsr_core::caption::insert_sei(&p.data, &sei, self.hevc);
                }
            }
            let tags = self
                .mux
                .video(&p.data, p.key, p.dts / 10_000, p.pts / 10_000);
            self.emit(tags)?;
        }
        Ok(())
    }

    /// NV12 / P010 planes (Y, UV), tightly packed.
    fn dbr_tick(&mut self) {
        if self.captions {
            let t = obsr_core::rtmp::dbr::target();
            if t != 0 && t != self.kbps {
                log::info!("dynamic bitrate: {} -> {t} kbps", self.kbps);
                self.venc.set_bitrate(t);
                self.kbps = t;
            }
        }
    }

    pub fn video(&mut self, planes: &[Vec<u8>]) -> Result<(), String> {
        self.dbr_tick();
        self.buf.clear();
        for p in planes {
            self.buf.extend_from_slice(p);
        }
        // the output frame counter runs at the canvas rate; each track
        // takes every `div`-th frame
        let tick = self.frame;
        self.frame += 1;
        let buf = std::mem::take(&mut self.buf);
        let r = if tick % self.main_div as i64 == 0 {
            let pts = (tick as f64 * self.frame_ms * 10_000.0) as i64;
            let first = tick == 0;
            let r = match self.main_scale {
                Some(((sw, sh), (dw, dh))) => {
                    let s = obsr_core::color::scale_nv12(&buf, sw, sh, dw, dh);
                    self.venc.encode(&s, pts, first)
                }
                None => self.venc.encode(&buf, pts, first),
            };
            Some(r)
        } else {
            None
        };
        // extra tracks (multitrack video)
        let mut tags = Vec::new();
        {
            let (sw, sh) = self.src;
            for t in &mut self.extra {
                if tick % t.div as i64 != 0 {
                    continue;
                }
                let pts = (tick as f64 * self.frame_ms * 10_000.0) as i64;
                let s = obsr_core::color::scale_nv12(&buf, sw, sh, t.width, t.height);
                let first = t.frame == 0;
                t.frame += 1;
                for p in t.enc.encode(&s, pts, first).map_err(|e| e.to_string())? {
                    tags.extend(t.mux.video(&p.data, p.key, p.dts / 10_000, p.pts / 10_000));
                }
            }
        }
        self.buf = buf;
        if let Some(r) = r {
            let pk = r.map_err(|e| e.to_string())?;
            self.video_packets(pk)?;
        }
        self.emit(tags)
    }


    /// One frame as an NV12 / P010 texture (gpu_encode_thread).
    pub fn video_texture(&mut self, tex: &ID3D11Texture2D) -> Result<(), String> {
        self.dbr_tick();
        let pts = (self.frame as f64 * self.frame_ms * 10_000.0) as i64;
        self.frame += 1;
        let pk = self
            .venc
            .encode_texture(tex, pts, self.frame == 1)
            .map_err(|e| e.to_string())?;
        self.video_packets(pk)
    }

    /// One mixer tick, planar f32.
    pub fn audio(&mut self, planar: &[f32]) -> Result<(), String> {
        self.pcm.clear();
        for i in 0..AUDIO_OUTPUT_FRAMES {
            for ch in 0..self.channels {
                let v = planar[ch * AUDIO_OUTPUT_FRAMES + i].clamp(-1.0, 1.0);
                self.pcm.push((v * 32767.0) as i16);
            }
        }
        let pcm = std::mem::take(&mut self.pcm);
        let r = self.aenc.encode(&pcm);
        self.pcm = pcm;
        for p in r.map_err(|e| e.to_string())? {
            let tags = self.mux.audio(&p.data, p.pts / 10_000);
            self.emit(tags)?;
        }
        Ok(())
    }

    /// Drain the encoder and close the sink (ends the RTMP stream / mux input).
    pub fn finish(&mut self) {
        if self.captions {
            obsr_core::rtmp::dbr::stop();
        }
        if let Ok(p) = self.venc.flush() {
            let _ = self.video_packets(p);
        }
        let mut tags = Vec::new();
        for t in &mut self.extra {
            if let Ok(ps) = t.enc.flush() {
                for p in ps {
                    tags.extend(t.mux.video(&p.data, p.key, p.dts / 10_000, p.pts / 10_000));
                }
            }
        }
        let _ = self.emit(tags);
        if let Some(mut s) = self.sink.take() {
            let _ = s.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::*;
    use crate::d3d::Device;
    use obsr_core::scene::{BlendType, Crop, ScaleFilter};

    /// The renderer converts straight into an NV12 texture that a consumer
    /// on another thread reads (texture-encoding hand-off).
    #[test]
    fn nv12_texture_feed() {
        let Ok(dev) = Device::new() else {
            assert!(std::env::var_os("OBSR_REQUIRE_D3D").is_none());
            return;
        };
        let mut comp = Compositor::new(&dev, (16, 16), (16, 16)).unwrap();
        let item = DrawItem {
            source: DrawSource::Color {
                rgba: [1.0, 1.0, 1.0, 1.0],
                width: 16,
                height: 16,
            },
            deinterlace: None,
            passes: Vec::new(),
            key: "w",
            transform: obsr_core::math::Affine2::IDENTITY,
            crop: Crop::default(),
            filter: ScaleFilter::Disable,
            blend: BlendType::Normal,
            opacity: 1.0,
            effect: None,
            time: 0.0,
            luma: None,
            mask: None,
            clut: None,
            layer: 0,
            premultiplied: false,
            gamma_alpha: false,
            srgb_off: false,
        };
        let (tx, rx) = mpsc::channel();
        let d2 = Gpu(dev.clone());
        let feed = GpuFeed::start_consumer(
            Box::new(move |t| {
                let g = &d2;
                let dev = &g.0;
                unsafe {
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    t.GetDesc(&mut desc);
                    desc.Usage = D3D11_USAGE_STAGING;
                    desc.BindFlags = 0;
                    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                    let mut st = None;
                    dev.device
                        .CreateTexture2D(&desc, None, Some(&mut st))
                        .map_err(|e| e.to_string())?;
                    let st = st.unwrap();
                    dev.context.CopyResource(&st, t);
                    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                    dev.context
                        .Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))
                        .map_err(|e| e.to_string())?;
                    let p = m.pData as *const u8;
                    let y = *p;
                    let u = *p.add(m.RowPitch as usize * 16);
                    dev.context.Unmap(&st, 0);
                    let _ = tx.send((y, u));
                }
                Ok(())
            }),
            16,
            16,
            false,
        );
        comp.render_scene(std::slice::from_ref(&item)).unwrap();
        comp.convert_output();
        feed.submit(&mut comp, &dev);
        let (y, u) = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("frame");
        feed.close();
        assert!((y as i32 - 235).abs() <= 2, "Y {y}");
        assert!((u as i32 - 128).abs() <= 2, "U {u}");
        assert_eq!(feed.frames.load(Ordering::Relaxed), 1);
    }
}
