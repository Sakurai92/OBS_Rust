//! In-process encode path (libobs model): Media Foundation H.264/AAC encoders
//! -> FLV mux -> own RTMP client (rtmp-stream.c) or an ffmpeg `-c copy`
//! muxer process for files (obs-ffmpeg-mux).

use crate::ffmpeg_out::{OutputConfig, Target, VideoEncoder};
use crate::mf_encode::{AacEncoder, H264Encoder, H264Settings};
use obsr_core::audio::AUDIO_OUTPUT_FRAMES;
use obsr_core::flv::{tag_bytes, FlvMeta, FlvMuxer, VideoCodec};
use obsr_core::video_io::VideoFormat;
use std::io::Write;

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
}

/// Whether this config can use the in-process encoders.
pub fn eligible(cfg: &OutputConfig) -> bool {
    let Some((codec, _)) = codec_of(cfg) else {
        return false;
    };
    let hw = true;
    let target = match &cfg.target {
        Target::Stream { url } => url.starts_with("rtmp://") || url.starts_with("rtmps://"),
        Target::File { format, .. } => {
            matches!(
                format.as_str(),
                "mp4" | "mkv" | "mov" | "flv" | "ts" | "mpegts"
            )
        }
        _ => false,
    };
    let fmt_ok = match codec {
        VideoCodec::H264 => cfg.color.format == VideoFormat::Nv12,
        VideoCodec::Hevc => matches!(cfg.color.format, VideoFormat::Nv12 | VideoFormat::P010),
    };
    hw && target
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
    pub fn new(cfg: &OutputConfig, sink: Box<dyn Write + Send>) -> Result<Self, String> {
        let (codec, depth) = codec_of(cfg).ok_or("codec")?;
        let venc = H264Encoder::new(&H264Settings {
            codec,
            ten_bit: depth == 10,
            color: cfg.color.space,
            full_range: cfg.color.full_range,
            width: cfg.width,
            height: cfg.height,
            fps_num: cfg.fps_num,
            fps_den: cfg.fps_den,
            kbps: cfg.video_bitrate_kbps,
            keyint_sec: 2,
            hardware: true,
        })
        .map_err(|e| format!("{codec:?} mft: {e}"))?;
        if !venc.hardware {
            return Err(format!("no hardware {codec:?} MFT"));
        }
        let aenc = AacEncoder::new(cfg.sample_rate, cfg.channels as u32, cfg.audio_bitrate_kbps)
            .map_err(|e| format!("aac mft: {e}"))?;
        let fps = cfg.fps_num as f64 / cfg.fps_den.max(1) as f64;
        let mux = FlvMuxer::new(FlvMeta {
            codec,
            bit_depth: depth,
            width: cfg.width,
            height: cfg.height,
            fps,
            video_kbps: cfg.video_bitrate_kbps,
            audio_kbps: cfg.audio_bitrate_kbps,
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
        };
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
        for p in p {
            let tags = self
                .mux
                .video(&p.data, p.key, p.dts / 10_000, p.pts / 10_000);
            self.emit(tags)?;
        }
        Ok(())
    }

    /// NV12 / P010 planes (Y, UV), tightly packed.
    pub fn video(&mut self, planes: &[Vec<u8>]) -> Result<(), String> {
        self.buf.clear();
        for p in planes {
            self.buf.extend_from_slice(p);
        }
        let pts = (self.frame as f64 * self.frame_ms * 10_000.0) as i64;
        self.frame += 1;
        let buf = std::mem::take(&mut self.buf);
        let r = self.venc.encode(&buf, pts, self.frame == 1);
        self.buf = buf;
        let pk = r.map_err(|e| e.to_string())?;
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
        if let Ok(p) = self.venc.flush() {
            let _ = self.video_packets(p);
        }
        if let Some(mut s) = self.sink.take() {
            let _ = s.flush();
        }
    }
}
