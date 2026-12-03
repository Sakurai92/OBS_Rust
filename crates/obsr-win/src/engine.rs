//! The running "obs" instance: graphics thread, audio thread and outputs.
//! Port (by behaviour) of libobs/obs-video.c obs_graphics_thread,
//! obs-audio.c audio thread wiring, obs-source-transition.c, and the
//! frontend's output handling (frontend/utility/BasicOutputHandler.cpp).

use crate::camera::Camera;
use crate::capture::{self, CaptureTarget, WgcCapture};
use crate::clock::{now_ns, sleep_until_ns};
use crate::compositor::{AlphaMode, Canvas, Compositor, DrawItem, DrawSource, TransitionKind};
use crate::d3d::Device;
use crate::ffmpeg_out::{
    find_ffmpeg, save_replay, FfmpegOutput, OutputConfig, Target, VideoEncoder,
};
use crate::sources::{ImageSource, MediaSource, Slideshow, TextSource, VideoInput};
use crate::wasapi::{Resampler, WasapiCapture, WasapiRender};
use obsr_core::audio::{AudioMixer, SourceAudio};
use obsr_core::math::Affine2;
use obsr_core::profile::Profile;
use obsr_core::scene::{BlendType, Crop, ScaleFilter};
use obsr_core::source::SourceKind;
use obsr_core::video_filters::{is_video_filter, VideoFilter};
use obsr_core::video_io::{VideoFormat, VideoOutput, VideoOutputInfo};
use obsr_core::SceneCollection;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

#[derive(Clone, Default)]
pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub serial: u64,
}

#[derive(Clone, Debug, Default)]
pub struct EngineStats {
    pub fps: f64,
    pub render_ms: f64,
    pub skipped_frames: u64,
    pub total_frames: u64,
    pub recording_since: Option<u64>,
    /// Recording paused at this time (the timer stops while paused).
    pub recording_paused_at: Option<u64>,
    pub streaming_since: Option<u64>,
    pub replay_since: Option<u64>,
    pub last_error: Option<String>,
    /// Bytes allocated by the core for frames/audio (for the memory display).
    pub core_bytes: usize,
    /// Streaming output bitrate over the last second.
    pub stream_kbps: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OutputKind {
    Recording,
    Streaming,
    ReplayBuffer,
}

struct ActiveOutput {
    out: Arc<FfmpegOutput>,
    /// Raw path: connection to the raw video output.
    video_input: Option<u64>,
    /// Texture path: NVENC codec used by the graphics thread.
    nvenc: Option<crate::nvenc::Codec>,
    path: Option<PathBuf>,
    /// encoder / track settings this output was started with
    plan: obsr_core::profile::OutputPlan,
}

/// NVENC codec for the selected encoder, if the texture path can be used.
fn nvenc_codec(e: VideoEncoder) -> Option<crate::nvenc::Codec> {
    use crate::nvenc::Codec;
    let c = match e {
        VideoEncoder::NvencH264 => Codec::H264,
        VideoEncoder::NvencHevc => Codec::Hevc,
        VideoEncoder::NvencAv1 => Codec::Av1,
        _ => return None,
    };
    match crate::nvenc::available() {
        Ok(()) => Some(c),
        Err(e) => {
            log::warn!("NVENC texture path unavailable, using ffmpeg: {e}");
            None
        }
    }
}

struct Transition {
    from: String,
    to: String,
    start: u64,
    duration: u64,
    kind: TransitionKind,
    /// T-bar position while the user drags it
    manual: Option<f32>,
}

const REPLAY_SEGMENT_SECS: u32 = 2;
/// Name under which the stinger video's player/audio runs.
pub const STINGER_SOURCE: &str = "__stinger__";

pub struct Shared {
    pub collection: Mutex<SceneCollection>,
    pub profile: Mutex<Profile>,
    /// Program output preview.
    pub preview: Mutex<PreviewFrame>,
    /// Studio-mode preview (the scene being edited).
    pub studio_preview: Mutex<PreviewFrame>,
    pub studio_mode: AtomicBool,
    /// Preview rendering on/off (OBS' "プレビュー無効化"): saves GPU readback work.
    pub preview_enabled: AtomicBool,
    /// the running canvas is HDR (set at start)
    pub hdr_active: AtomicBool,
    /// HDR preview window: (hwnd, w, h, image rect, overlay rects + sRGB colours)
    #[allow(clippy::type_complexity)]
    pub hdr_preview: Mutex<Option<(isize, u32, u32, [f32; 4], Vec<([f32; 4], [f32; 4])>)>>,
    /// Source selected in the UI (for the "screenshot selected source" hotkey).
    pub selected_source: Mutex<Option<String>>,
    /// A multiview window is open: keep every scene's sources alive and
    /// render scene thumbnails (`thumbs`).
    pub multiview: AtomicBool,
    pub thumbs: Mutex<HashMap<String, PreviewFrame>>,
    /// Open scene/source/preview projectors: (id, what, max width).
    pub views: Mutex<Vec<(u64, ViewTarget, u32)>>,
    pub view_frames: Mutex<HashMap<u64, PreviewFrame>>,
    /// One-shot screenshots: (what, png path).
    pub screenshots: Mutex<Vec<(ViewTarget, PathBuf)>>,
    /// pending stream reconnect: (due time ns, attempt)
    pub reconnect: Mutex<Option<(u64, u32)>>,
    /// Per audio source: peak dB per channel.
    pub levels: Mutex<HashMap<String, Vec<f32>>>,
    pub stats: Mutex<EngineStats>,
    pub encoder: Mutex<VideoEncoder>,
    /// Notifications for the UI (replay saved, errors...).
    pub messages: Mutex<Vec<String>>,
    pub monitoring_device: Mutex<String>,
    /// Push-to-talk / push-to-mute: sources forced silent right now.
    pub forced_mute: Mutex<std::collections::HashSet<String>>,
    /// script frontend hotkeys pressed / released (name, pressed), drained by the UI
    pub script_hotkey_events: Mutex<Vec<(String, bool)>>,
    /// recording chapter markers (seconds from start, name) for the current file
    pub chapters: Mutex<Vec<(f64, String)>>,
    /// Virtual camera: (video connection id, queue).
    vcam: Mutex<Option<u64>>,
    /// Last finished recording / saved replay.
    pub last_output_path: Mutex<Option<PathBuf>>,
    /// last screenshot file (obs_frontend_get_last_screenshot)
    pub last_screenshot: Mutex<Option<PathBuf>>,
    /// Set by remote control (obs-websocket) so the UI saves the collection.
    pub dirty: AtomicBool,
    stop: AtomicBool,
    video: Mutex<Option<Arc<VideoOutput>>>,
    outputs: Mutex<HashMap<OutputKind, ActiveOutput>>,
    mixer: Mutex<Option<AudioMixer>>,
    transition: Mutex<Option<Transition>>,
}

pub struct Engine {
    pub shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

fn replay_dir() -> PathBuf {
    std::env::temp_dir().join(format!("obs-rust-replay-{}", std::process::id()))
}

impl Engine {
    pub fn start(collection: SceneCollection, profile: Profile) -> Self {
        obsr_core::audio_filters::set_external_factory(crate::vst::create_filter);
        let encoder = VideoEncoder::from_obs_id(&profile.stream_encoder);
        let shared = Arc::new(Shared {
            collection: Mutex::new(collection),
            profile: Mutex::new(profile),
            preview: Mutex::new(PreviewFrame::default()),
            studio_preview: Mutex::new(PreviewFrame::default()),
            studio_mode: AtomicBool::new(false),
            preview_enabled: AtomicBool::new(true),
            hdr_active: AtomicBool::new(false),
            hdr_preview: Mutex::new(None),
            selected_source: Mutex::new(None),
            multiview: AtomicBool::new(false),
            thumbs: Mutex::new(HashMap::new()),
            views: Mutex::new(Vec::new()),
            view_frames: Mutex::new(HashMap::new()),
            screenshots: Mutex::new(Vec::new()),
            reconnect: Mutex::new(None),
            levels: Mutex::new(HashMap::new()),
            stats: Mutex::new(EngineStats::default()),
            encoder: Mutex::new(encoder),
            messages: Mutex::new(Vec::new()),
            monitoring_device: Mutex::new("default".into()),
            last_output_path: Mutex::new(None),
            last_screenshot: Mutex::new(None),
            vcam: Mutex::new(None),
            forced_mute: Mutex::new(Default::default()),
            script_hotkey_events: Mutex::new(Vec::new()),
            chapters: Mutex::new(Vec::new()),
            dirty: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            video: Mutex::new(None),
            outputs: Mutex::new(HashMap::new()),
            mixer: Mutex::new(None),
            transition: Mutex::new(None),
        });
        let s1 = shared.clone();
        let s2 = shared.clone();
        let threads = vec![
            std::thread::Builder::new()
                .name("libobs: graphics thread".into())
                .spawn(move || {
                    if let Err(e) = graphics_thread(&s1) {
                        log::error!("graphics thread: {e}");
                        s1.stats.lock().last_error = Some(format!("グラフィックス初期化失敗: {e}"));
                    }
                })
                .unwrap(),
            std::thread::Builder::new()
                .name("audio-io: audio thread".into())
                .spawn(move || audio_thread(&s2))
                .unwrap(),
        ];
        Self { shared, threads }
    }

    pub fn is_active(&self, kind: OutputKind) -> bool {
        self.shared.outputs.lock().contains_key(&kind)
    }

    /// Start recording, streaming or the replay buffer.
    pub fn start_output(&self, kind: OutputKind) -> Result<(), String> {
        if self.is_active(kind) {
            return Ok(());
        }
        let video = self
            .shared
            .video
            .lock()
            .clone()
            .ok_or("映像がまだ初期化されていません")?;
        let p = self.shared.profile.lock().clone();
        let plan = match kind {
            OutputKind::Streaming => p.stream_plan(),
            OutputKind::Recording => p.rec_plan(),
            OutputKind::ReplayBuffer => {
                let mut pl = p.rec_plan();
                if pl.custom.is_some() || pl.lossless {
                    pl = p.stream_plan();
                }
                pl
            }
        };
        let (target, path) = match kind {
            OutputKind::Recording if plan.custom.is_some() => {
                let c = plan.custom.as_ref().unwrap();
                if c.to_file {
                    let dir = if c.path.is_empty() {
                        rec_dir(&p)
                    } else {
                        PathBuf::from(&c.path)
                    };
                    std::fs::create_dir_all(&dir)
                        .map_err(|e| format!("録画フォルダを作れません: {e}"))?;
                    let base =
                        obsr_core::profile::format_filename(&p.filename_format, local_time(), &p);
                    let ext = if c.extension.is_empty() {
                        "mp4"
                    } else {
                        &c.extension
                    };
                    let path = dir.join(format!("{base}.{ext}"));
                    (
                        Target::Custom {
                            dest: path.display().to_string(),
                            format: c.format.clone(),
                        },
                        Some(path),
                    )
                } else {
                    if c.url.is_empty() {
                        return Err("カスタム出力の URL が設定されていません".into());
                    }
                    (
                        Target::Custom {
                            dest: c.url.clone(),
                            format: c.format.clone(),
                        },
                        None,
                    )
                }
            }
            OutputKind::Recording => {
                let dir = rec_dir(&p);
                std::fs::create_dir_all(&dir)
                    .map_err(|e| format!("録画フォルダを作れません: {e}"))?;
                let fmt = if plan.lossless {
                    "avi"
                } else {
                    p.rec_format.as_str()
                };
                let ext = OutputConfig::file_extension(fmt);
                let mut base =
                    obsr_core::profile::format_filename(&p.filename_format, local_time(), &p);
                if p.no_space {
                    base = base.replace(' ', "_");
                }
                let mut path = dir.join(format!("{base}.{ext}"));
                // OverwriteIfExists off: "name (2).mkv", like OBS
                let mut n = 2;
                while !p.overwrite && path.exists() {
                    path = dir.join(format!("{base} ({n}).{ext}"));
                    n += 1;
                }
                (
                    Target::File {
                        path: path.clone(),
                        format: fmt.to_string(),
                    },
                    Some(path),
                )
            }
            OutputKind::Streaming => {
                if p.stream_server.is_empty() {
                    return Err("配信サーバーが設定されていません（設定 → 配信）".into());
                }
                let srv = &p.stream_server;
                if srv.starts_with("http://") || srv.starts_with("https://") {
                    (
                        Target::Whip {
                            url: srv.clone(),
                            token: p.stream_key.clone(),
                        },
                        None,
                    )
                } else {
                    let mut url = if srv.starts_with("srt://") || p.stream_key.is_empty() {
                        srv.clone()
                    } else {
                        format!("{}/{}", srv.trim_end_matches('/'), p.stream_key)
                    };
                    // custom server authentication (rtmp://user:pass@host/app)
                    if p.stream_service.is_empty() && p.use_auth && !p.auth_user.is_empty() {
                        if let Some(i) = url.find("://") {
                            url.insert_str(i + 3, &format!("{}:{}@", p.auth_user, p.auth_pass));
                        }
                    }
                    (Target::Stream { url }, None)
                }
            }
            OutputKind::ReplayBuffer => {
                let dir = replay_dir();
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let wrap = p.replay_buffer_seconds.div_ceil(REPLAY_SEGMENT_SECS) + 3;
                (
                    Target::Segments {
                        dir,
                        segment_secs: REPLAY_SEGMENT_SECS,
                        wrap,
                    },
                    None,
                )
            }
        };
        let encoder = if plan.lossless {
            VideoEncoder::Utvideo
        } else {
            VideoEncoder::from_obs_id(&plan.encoder)
        };
        if self.shared.hdr_active.load(Ordering::Relaxed)
            && matches!(
                encoder,
                VideoEncoder::NvencH264
                    | VideoEncoder::QsvH264
                    | VideoEncoder::AmfH264
                    | VideoEncoder::X264
            )
        {
            return Err(
                "HDR（Rec. 2100）では H.264 エンコーダは使えません。HEVC か AV1 を選んでください"
                    .into(),
            );
        }
        let scaled = plan
            .rescale
            .filter(|r| *r != (p.output_width, p.output_height))
            .is_some();
        // NVENC texture path unless the frame has to be scaled or encoded by a custom encoder
        let nvenc = if scaled || plan.custom.is_some() {
            None
        } else {
            nvenc_codec(encoder)
        };
        let cfg = OutputConfig {
            encoded: nvenc.map(|c| c.fourcc().to_string()),
            delay_secs: if kind == OutputKind::Streaming && p.delay_enabled {
                p.delay_secs
            } else {
                0
            },
            color: (
                crate::compositor::ColorSpace::from_obs(&p.color_space),
                p.full_range,
            ),
            enc: crate::ffmpeg_out::EncOpts {
                rate_control: plan.rate_control.clone(),
                cqp: plan.cqp,
                keyint_sec: plan.keyint_sec,
                preset: plan.preset.clone(),
                profile: plan.profile.clone(),
                bframes: match nvenc {
                    Some(crate::nvenc::Codec::Av1) | None => 0,
                    Some(_) => plan.bframes,
                },
                tracks: plan.tracks.clone(),
                audio_codec: plan.audio_codec.clone(),
                x264_opts: plan.x264_opts.clone(),
                mux_custom: plan.mux_custom.clone(),
                rescale: plan.rescale,
                custom: plan.custom.clone(),
                hdr: self.shared.hdr_active.load(Ordering::Relaxed),
                hdr_peak: p.hdr_peak,
            },
            split_secs: if kind == OutputKind::Recording && p.split_file && !p.split_manual {
                if p.split_by_size {
                    // size → time with the configured bitrates (ffmpeg's segmenter splits by time)
                    let kbps = (p.video_bitrate_kbps + p.audio_bitrate_kbps).max(100) as u64;
                    ((p.split_mb as u64 * 8 * 1024) / kbps).max(10) as u32
                } else {
                    p.split_minutes * 60
                }
            } else {
                0
            },
            ffmpeg: find_ffmpeg(),
            target,
            width: p.output_width,
            height: p.output_height,
            fps_num: p.fps_num,
            fps_den: p.fps_den,
            sample_rate: p.sample_rate,
            channels: p.channels,
            encoder,
            video_bitrate_kbps: plan.bitrate,
            audio_bitrate_kbps: plan
                .tracks
                .first()
                .map(|t| t.1)
                .unwrap_or(p.audio_bitrate_kbps),
        };
        let out = FfmpegOutput::start(&cfg).map_err(|e| e.to_string())?;
        if let Some(m) = self.shared.mixer.lock().as_mut() {
            for &t in &out.tracks {
                m.set_track_active(t, true);
            }
        }
        // MEMORY: the NVENC path never connects to the raw video output, so the
        // raw frame cache and GPU readback stay unallocated.
        let video_input = if nvenc.is_none() {
            let o2 = out.clone();
            Some(video.connect(1, Box::new(move |f| o2.write_video(&f.data))))
        } else {
            None
        };
        log::info!(
            "{kind:?} started ({})",
            if nvenc.is_some() {
                "NVENC texture"
            } else {
                "ffmpeg encoder"
            }
        );
        self.shared.outputs.lock().insert(
            kind,
            ActiveOutput {
                out,
                video_input,
                nvenc,
                path,
                plan,
            },
        );
        let mut st = self.shared.stats.lock();
        let now = Some(now_ns());
        match kind {
            OutputKind::Recording => st.recording_since = now,
            OutputKind::Streaming => st.streaming_since = now,
            OutputKind::ReplayBuffer => st.replay_since = now,
        }
        Ok(())
    }

    /// Stop an output; returns the recording path if any. Finalizing runs in the background.
    pub fn stop_output(&self, kind: OutputKind) -> Option<PathBuf> {
        if kind == OutputKind::Streaming {
            *self.shared.reconnect.lock() = None;
        }
        let p = stop_output(&self.shared, kind);
        if p.is_some() {
            *self.shared.last_output_path.lock() = p.clone();
        }
        if kind == OutputKind::Recording {
            let ch = std::mem::take(&mut *self.shared.chapters.lock());
            if let (Some(path), false) = (p.clone(), ch.is_empty()) {
                std::thread::spawn(move || write_chapters(&path, &ch));
            }
        }
        p
    }

    /// obs_frontend_recording_add_chapter: a chapter marker at the current
    /// recording time (written into MP4 / MOV / MKV files when they finish).
    pub fn add_chapter(&self, name: &str) -> bool {
        let Some(since) = self.shared.stats.lock().recording_since else {
            return false;
        };
        let t = now_ns().saturating_sub(since) as f64 / 1e9;
        let mut ch = self.shared.chapters.lock();
        let name = if name.is_empty() {
            format!("Unnamed {}", ch.len() + 1)
        } else {
            name.to_string()
        };
        ch.push((t, name));
        true
    }

    /// "録画ファイルの分割": finish the current file and continue in a new one.
    pub fn split_recording(&self) -> Result<(), String> {
        if !self.is_active(OutputKind::Recording) {
            return Err("録画していません".into());
        }
        let since = self.shared.stats.lock().recording_since;
        self.stop_output(OutputKind::Recording);
        let r = self.start_output(OutputKind::Recording);
        // the recording timer keeps running across parts, like OBS
        if r.is_ok() {
            self.shared.stats.lock().recording_since = since;
        }
        r
    }

    /// Settings/Stats "統計をリセット": frame counters start again.
    pub fn reset_stats(&self) {
        let mut st = self.shared.stats.lock();
        st.skipped_frames = 0;
        st.total_frames = 0;
    }

    /// Save the replay buffer (like OBS' "Save Replay" hotkey). Runs in the background.
    pub fn save_replay(&self) -> Result<(), String> {
        if !self.is_active(OutputKind::ReplayBuffer) {
            return Err("リプレイバッファが開始されていません".into());
        }
        let p = self.shared.profile.lock().clone();
        let dir = rec_dir(&p);
        let _ = std::fs::create_dir_all(&dir);
        let ext = OutputConfig::file_extension(&p.rec_format);
        let ext = if ext == "flv" { "mkv" } else { ext };
        // GetFormatString: prefix + filename format + suffix
        let mut name = obsr_core::profile::format_filename(&p.filename_format, local_time(), &p);
        if !p.rb_prefix.is_empty() {
            let mut pre = p.rb_prefix.clone();
            if !pre.ends_with(' ') {
                pre.push(' ');
            }
            name.insert_str(0, &pre);
        }
        if !p.rb_suffix.is_empty() {
            if !p.rb_suffix.starts_with(' ') {
                name.push(' ');
            }
            name.push_str(&p.rb_suffix);
        }
        let out = dir.join(format!("{name}.{ext}"));
        let sh = self.shared.clone();
        std::thread::spawn(move || {
            let msg = match save_replay(
                &find_ffmpeg(),
                &replay_dir(),
                REPLAY_SEGMENT_SECS,
                p.replay_buffer_seconds,
                &out,
            ) {
                Ok(()) => {
                    *sh.last_output_path.lock() = Some(out.clone());
                    format!("リプレイを保存しました: {}", out.display())
                }
                Err(e) => format!("リプレイの保存に失敗: {e}"),
            };
            sh.messages.lock().push(msg);
        });
        Ok(())
    }

    /// After loading another scene collection: show its program scene
    /// immediately (no transition from a scene that no longer exists).
    pub fn reset_program(&self) {
        *self.shared.transition.lock() = None;
        let mut c = self.shared.collection.lock();
        if c.scene(&c.current_program_scene).is_none() {
            c.current_program_scene = c.current_scene.clone();
        }
        if c.scene(&c.current_scene).is_none() {
            let first = c.scene_order.first().cloned().unwrap_or_default();
            c.current_scene = first.clone();
            c.current_program_scene = first;
        }
    }

    /// Media source controls ("play" | "pause" | "stop" | "restart").
    pub fn media_control(&self, source: &str, action: &str) {
        if let Some(p) = crate::media::player(source) {
            p.control(action);
        }
    }

    /// Pause / resume the recording (OBS' pause button).
    pub fn set_recording_paused(&self, pause: bool) {
        let outs = self.shared.outputs.lock();
        let Some(o) = outs.get(&OutputKind::Recording) else {
            return;
        };
        if o.out.paused.swap(pause, Ordering::Relaxed) == pause {
            return;
        }
        let mut st = self.shared.stats.lock();
        let now = now_ns();
        if pause {
            st.recording_paused_at = Some(now);
        } else if let (Some(at), Some(since)) = (st.recording_paused_at.take(), st.recording_since)
        {
            st.recording_since = Some(since + (now - at));
        }
    }

    pub fn recording_paused(&self) -> bool {
        self.shared
            .outputs
            .lock()
            .get(&OutputKind::Recording)
            .map(|o| o.out.paused.load(Ordering::Relaxed))
            .unwrap_or(false)
    }

    /// Called by the UI every frame: restarts a dropped stream when due.
    pub fn poll_reconnect(&self) {
        let due = { *self.shared.reconnect.lock() };
        if let Some((at, attempt)) = due {
            if now_ns() >= at {
                match self.start_output(OutputKind::Streaming) {
                    Ok(()) => {
                        log::info!("stream reconnected (attempt {attempt})");
                        // keep the attempt count until the stream stays up; reset on success
                        *self.shared.reconnect.lock() = None;
                    }
                    Err(e) => {
                        let p = self.shared.profile.lock().clone();
                        if attempt < p.max_retries {
                            *self.shared.reconnect.lock() = Some((
                                now_ns() + p.retry_delay.max(1) as u64 * 1_000_000_000,
                                attempt + 1,
                            ));
                        } else {
                            *self.shared.reconnect.lock() = None;
                            self.shared
                                .messages
                                .lock()
                                .push(format!("再接続できませんでした: {e}"));
                        }
                    }
                }
            }
        }
    }

    pub fn reconnecting(&self) -> bool {
        self.shared.reconnect.lock().is_some()
    }

    /// OBS' screenshot: saved as "Screenshot <date>.png" in the recording folder.
    pub fn screenshot(&self, t: ViewTarget) {
        let dir = rec_dir(&self.shared.profile.lock());
        let path = dir.join(format!("Screenshot {}.png", local_timestamp()));
        *self.shared.last_screenshot.lock() = Some(path.clone());
        self.shared.screenshots.lock().push((t, path));
    }

    /// Open / close a projector view; frames appear in `shared.view_frames`.
    pub fn set_view(&self, id: u64, t: Option<(ViewTarget, u32)>) {
        let mut v = self.shared.views.lock();
        v.retain(|x| x.0 != id);
        if let Some((t, w)) = t {
            v.push((id, t, w));
        }
    }

    /// Start the virtual camera (raw NV12 output → OBS' shared memory queue).
    pub fn start_virtualcam(&self) -> Result<(), String> {
        if self.shared.vcam.lock().is_some() {
            return Ok(());
        }
        if !crate::virtualcam::driver_installed() {
            return Err("OBS の仮想カメラドライバが見つかりません。OBS Studio をインストールすると仮想カメラ（OBS Virtual Camera）が登録され、OBS_Rust から使えるようになります".into());
        }
        let video = self
            .shared
            .video
            .lock()
            .clone()
            .ok_or("映像がまだ初期化されていません")?;
        let p = self.shared.profile.lock().clone();
        let interval = p.fps_den as u64 * 10_000_000 / p.fps_num.max(1) as u64;
        let cam = crate::virtualcam::VirtualCam::create(p.output_width, p.output_height, interval)?;
        let w = p.output_width;
        let id = video.connect(
            1,
            Box::new(move |f| {
                if f.data.len() >= 2 {
                    cam.write(&f.data[0], &f.data[1], w, f.timestamp);
                }
            }),
        );
        *self.shared.vcam.lock() = Some(id);
        Ok(())
    }

    pub fn stop_virtualcam(&self) {
        if let Some(id) = self.shared.vcam.lock().take() {
            if let Some(v) = self.shared.video.lock().clone() {
                v.disconnect(id); // drops the queue: readers see "stopping"
            }
        }
    }

    pub fn virtualcam_active(&self) -> bool {
        self.shared.vcam.lock().is_some()
    }

    /// Bytes written so far by an active output.
    pub fn output_bytes(&self, kind: OutputKind) -> u64 {
        self.shared
            .outputs
            .lock()
            .get(&kind)
            .map(|o| o.out.bytes_written.load(Ordering::Relaxed))
            .unwrap_or(0)
    }

    /// Scene switch with the current transition (port of TransitionToScene).
    pub fn transition_to(&self, scene: &str) {
        self.transition_with(scene, None, None);
    }

    /// Transition with another transition / duration (quick transitions).
    pub fn transition_with(&self, scene: &str, name: Option<&str>, duration_ms: Option<u32>) {
        let mut c = self.shared.collection.lock();
        if c.current_program_scene == scene {
            return;
        }
        let from = std::mem::replace(&mut c.current_program_scene, scene.to_string());
        let tname = name
            .map(String::from)
            .unwrap_or_else(|| c.current_transition.clone());
        let tr = c.transitions.iter().find(|t| t.name == tname).cloned();
        let kind = match &tr {
            Some(t) => TransitionKind::from_obs(&t.id, &t.settings),
            // collections without a transitions list: "Fade" is fade, "Cut" is cut
            None => (tname != "Cut" && tname != "カット").then_some(TransitionKind::Fade),
        };
        let mut dur = duration_ms.unwrap_or(c.transition_duration_ms) as u64 * 1_000_000;
        let settings = tr.as_ref().map(|t| t.settings.clone()).unwrap_or_default();
        drop(c);
        // stinger: the transition lasts as long as the video; cut at the transition point
        let kind = match kind {
            Some(TransitionKind::Stinger { path, .. }) => {
                let info = crate::media::probe_cached(&path);
                match info.duration_s.filter(|d| *d > 0.0) {
                    Some(len) => {
                        dur = (len * 1e9) as u64;
                        let point_s = if settings.get("tp_type").and_then(|v| v.as_i64()) == Some(1)
                        {
                            settings
                                .get("transition_point_frame")
                                .and_then(|v| v.as_f64())
                                .unwrap_or(0.0)
                                / info.fps
                        } else {
                            settings
                                .get("transition_point")
                                .and_then(|v| v.as_f64())
                                .unwrap_or(0.0)
                                / 1000.0
                        };
                        let matte =
                            match TransitionKind::from_obs("obs_stinger_transition", &settings) {
                                Some(TransitionKind::Stinger { matte, .. }) => matte,
                                _ => None,
                            };
                        Some(TransitionKind::Stinger {
                            path,
                            point: (point_s / len).clamp(0.0, 1.0) as f32,
                            matte,
                        })
                    }
                    None => Some(TransitionKind::Fade),
                }
            }
            k => k,
        };
        *self.shared.transition.lock() = kind.filter(|_| dur > 0).map(|kind| Transition {
            from,
            to: scene.to_string(),
            start: now_ns(),
            duration: dur,
            kind,
            manual: None,
        });
    }

    /// Studio mode T-bar: `Some(0..=1)` while dragging, `None` on release.
    /// Reaching the end finishes the transition; releasing at 0 cancels it.
    pub fn set_tbar(&self, v: Option<f32>) {
        // lock order: collection, then transition (same as the render loop)
        let mut c = self.shared.collection.lock();
        let mut tr = self.shared.transition.lock();
        match v {
            Some(p) => {
                let p = p.clamp(0.0, 1.0);
                if let Some(t) = tr.as_mut() {
                    t.manual = Some(p);
                } else if p > 0.0 {
                    let to = c.current_scene.clone();
                    if to == c.current_program_scene {
                        return;
                    }
                    let from = std::mem::replace(&mut c.current_program_scene, to.clone());
                    let t = c
                        .transitions
                        .iter()
                        .find(|t| t.name == c.current_transition)
                        .cloned();
                    let kind = t
                        .and_then(|t| TransitionKind::from_obs(&t.id, &t.settings))
                        .filter(|k| !matches!(k, TransitionKind::Stinger { .. }))
                        .unwrap_or(TransitionKind::Fade);
                    *tr = Some(Transition {
                        from,
                        to,
                        start: now_ns(),
                        duration: 1,
                        kind,
                        manual: Some(p),
                    });
                }
            }
            None => {
                if let Some(t) = tr.as_ref().filter(|t| t.manual.is_some()) {
                    if t.manual.unwrap_or(0.0) <= 0.001 {
                        c.current_program_scene = t.from.clone();
                    }
                    if t.manual.unwrap_or(0.0) <= 0.001 || t.manual.unwrap_or(0.0) >= 0.999 {
                        *tr = None;
                    }
                }
            }
        }
    }

    pub fn tbar(&self) -> Option<f32> {
        self.shared
            .transition
            .lock()
            .as_ref()
            .and_then(|t| t.manual)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        for k in [
            OutputKind::Recording,
            OutputKind::Streaming,
            OutputKind::ReplayBuffer,
        ] {
            stop_output(&self.shared, k);
        }
        self.shared.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// Remux a finished recording with chapter markers (ffmetadata).
fn write_chapters(path: &std::path::Path, ch: &[(f64, String)]) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    if !matches!(ext.as_str(), "mp4" | "mov" | "mkv" | "m4v") {
        return;
    }
    let mut meta = String::from(";FFMETADATA1\n");
    let marks: Vec<(f64, String)> = ch.to_vec();
    for (i, (t, n)) in marks.iter().enumerate() {
        let start = (t * 1000.0) as i64;
        let end = marks
            .get(i + 1)
            .map(|m| (m.0 * 1000.0) as i64)
            .unwrap_or(start + 86_400_000);
        let n = n.replace(['=', ';', '#', '\\', '\n'], " ");
        meta += &format!("[CHAPTER]\nTIMEBASE=1/1000\nSTART={start}\nEND={end}\ntitle={n}\n");
    }
    let mp = path.with_extension("chapters.txt");
    let tmp = path.with_extension(format!("chapters.{ext}"));
    if std::fs::write(&mp, meta).is_err() {
        return;
    }
    let mut cmd = std::process::Command::new(crate::ffmpeg_out::find_ffmpeg());
    cmd.args(["-y", "-loglevel", "error", "-i"])
        .arg(path)
        .args(["-f", "ffmetadata", "-i"])
        .arg(&mp)
        .args(["-map", "0", "-map_metadata", "0", "-map_chapters", "1", "-c", "copy"])
        .arg(&tmp);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let ok = cmd.status().map(|s| s.success()).unwrap_or(false);
    let _ = std::fs::remove_file(&mp);
    if ok && std::fs::rename(&tmp, path).is_ok() {
        log::info!("recording: wrote {} chapter(s) to {}", ch.len(), path.display());
    } else {
        let _ = std::fs::remove_file(&tmp);
        log::warn!("recording: chapters could not be written to {}", path.display());
    }
}

pub fn rec_dir(p: &Profile) -> PathBuf {
    if p.rec_path.is_empty() {
        std::env::var_os("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Videos"))
            .unwrap_or_else(|| PathBuf::from("."))
    } else {
        PathBuf::from(&p.rec_path)
    }
}

fn stop_output(shared: &Shared, kind: OutputKind) -> Option<PathBuf> {
    let o = shared.outputs.lock().remove(&kind)?;
    if let (Some(v), Some(id)) = (shared.video.lock().as_ref(), o.video_input) {
        v.disconnect(id);
    }
    {
        // tracks no other output still uses are no longer mixed
        let used: u32 = shared
            .outputs
            .lock()
            .values()
            .flat_map(|a| a.out.tracks.clone())
            .fold(0, |m, t| m | (1 << t));
        if let Some(m) = shared.mixer.lock().as_mut() {
            for t in 0..6 {
                m.set_track_active(t, used & (1 << t) != 0);
            }
        }
    }
    let mut st = shared.stats.lock();
    match kind {
        OutputKind::Recording => {
            st.recording_since = None;
            st.recording_paused_at = None;
        }
        OutputKind::Streaming => st.streaming_since = None,
        OutputKind::ReplayBuffer => st.replay_since = None,
    }
    drop(st);
    let out = o.out;
    // Advanced → 自動再多重化: mkv/flv/ts/mov recordings are rewrapped to mp4
    let remux = (kind == OutputKind::Recording)
        .then(|| {
            let p = shared.profile.lock();
            (p.auto_remux
                && !p.split_file
                && matches!(p.rec_format.as_str(), "mkv" | "flv" | "ts" | "mov"))
            .then(|| o.path.clone())
            .flatten()
        })
        .flatten();
    std::thread::spawn(move || {
        out.stop();
        if kind == OutputKind::ReplayBuffer {
            let _ = std::fs::remove_dir_all(replay_dir());
        }
        if let Some(src) = remux {
            let dst = src.with_extension("mp4");
            if !dst.exists() {
                let mut cmd = std::process::Command::new(find_ffmpeg());
                cmd.args(["-hide_banner", "-loglevel", "error", "-i"])
                    .arg(&src)
                    .args(["-map", "0", "-c", "copy", "-movflags", "+faststart"])
                    .arg(&dst)
                    .stdin(std::process::Stdio::null());
                {
                    use std::os::windows::process::CommandExt;
                    cmd.creation_flags(0x0800_0000);
                }
                match cmd.status() {
                    Ok(s) if s.success() => log::info!("auto remux: {}", dst.display()),
                    r => log::warn!("auto remux failed: {r:?}"),
                }
            }
        }
    });
    o.path
}

fn local_time() -> obsr_core::profile::TimeParts {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    obsr_core::profile::TimeParts {
        year: t.wYear as u32,
        month: t.wMonth as u32,
        day: t.wDay as u32,
        hour: t.wHour as u32,
        minute: t.wMinute as u32,
        second: t.wSecond as u32,
        weekday: t.wDayOfWeek as u32,
    }
}

/// OBS default filename format "%CCYY-%MM-%DD %hh-%mm-%ss".
fn local_timestamp() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

// ------------------------------------------------------------------ graphics

/// A flattened draw command (scene item resolved through nested scenes).
struct Flat {
    source: String,
    source_id: String,
    settings_key: String,
    transform: Affine2,
    crop: Crop,
    filter: ScaleFilter,
    blend: BlendType,
    /// blend_method "default" (linear, sRGB-aware) vs "srgb_off"
    srgb: bool,
    opacity: f32,
    color: Option<([f32; 4], u32, u32)>,
    filters: Vec<VideoFilter>,
}

/// What a projector / screenshot shows.
#[derive(Clone, Debug, PartialEq)]
pub enum ViewTarget {
    Program,
    /// studio mode preview (program when studio mode is off)
    Preview,
    Scene(String),
    Source(String),
}

/// Flatten a single source for a source projector / screenshot: fitted to the
/// canvas (`fit`) or drawn at its own size at the top-left. Returns its size.
fn flatten_view(
    c: &mut SceneCollection,
    t: &ViewTarget,
    sizes: &HashMap<String, (u32, u32)>,
    canvas: (u32, u32),
    fit: bool,
    out: &mut Vec<Flat>,
) -> (u32, u32) {
    let name = match t {
        ViewTarget::Scene(n) | ViewTarget::Source(n) => n.clone(),
        ViewTarget::Program => c.current_program_scene.clone(),
        ViewTarget::Preview => c.current_scene.clone(),
    };
    if c.scene(&name).is_some() {
        flatten(c, &name, Affine2::IDENTITY, 1.0, sizes, canvas, 0, out);
        return canvas;
    }
    let Some(src) = c.source(&name).cloned() else {
        return (0, 0);
    };
    let filters = video_filters(&src);
    let (w, h) = if src.id.starts_with("color_source") {
        (
            src.setting_i64("width").unwrap_or(canvas.0 as i64).max(1) as u32,
            src.setting_i64("height").unwrap_or(canvas.1 as i64).max(1) as u32,
        )
    } else {
        sizes
            .get(&name)
            .map(|&(w, h)| filtered_size(&filters, w, h))
            .unwrap_or((0, 0))
    };
    let (sw, sh) = (w.max(1) as f32, h.max(1) as f32);
    let s = if fit || w > canvas.0 || h > canvas.1 {
        (canvas.0 as f32 / sw).min(canvas.1 as f32 / sh)
    } else {
        1.0
    };
    let transform = if fit {
        Affine2::IDENTITY.scale(s, s).translate(
            (canvas.0 as f32 - sw * s) / 2.0,
            (canvas.1 as f32 - sh * s) / 2.0,
        )
    } else {
        Affine2::IDENTITY.scale(s, s)
    };
    let color = src.id.starts_with("color_source").then(|| {
        (
            obsr_core::video_filters::rgba_from_obs(
                src.setting_i64("color").unwrap_or(0xFFFFFFFFu32 as i64) as u32,
            ),
            w,
            h,
        )
    });
    out.push(Flat {
        settings_key: serde_json::to_string(&src.settings).unwrap_or_default(),
        source: name,
        source_id: src.id.clone(),
        transform,
        crop: Crop::default(),
        filter: ScaleFilter::Bilinear,
        blend: BlendType::Normal,
        srgb: true,
        opacity: 1.0,
        color,
        filters,
    });
    ((sw * s).round() as u32, (sh * s).round() as u32)
}

/// Raw input sizes after the video filter chain (filters can change size).
fn filtered_size(filters: &[VideoFilter], w: u32, h: u32) -> (u32, u32) {
    filters.iter().fold((w, h), |(w, h), f| f.output_size(w, h))
}

fn video_filters(src: &obsr_core::Source) -> Vec<VideoFilter> {
    // deinterlacing runs before the filters, like libobs
    let mode = src
        .extra
        .get("deinterlace_mode")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    let di = (mode > 0).then(|| VideoFilter::Deinterlace {
        mode,
        top: src
            .extra
            .get("deinterlace_field_order")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            == 0,
    });
    di.into_iter()
        .chain(
            src.filters
                .iter()
                .filter(|f| f.enabled && is_video_filter(&f.id))
                .filter_map(|f| VideoFilter::from_obs(&f.id, &f.settings)),
        )
        .collect()
}

struct ItemAnim {
    show: bool,
    start: u64,
    dur: u64,
    /// slide/swipe direction (unit vector), None = fade
    dir: Option<(f32, f32)>,
}

thread_local! {
    /// scene item show/hide transitions (render thread only)
    static ITEM_VIS: std::cell::RefCell<HashMap<(String, i64), bool>> = Default::default();
    static ITEM_ANIMS: std::cell::RefCell<HashMap<(String, i64), ItemAnim>> = Default::default();
}

/// OBS scene item show/hide transitions ("show_transition" / "hide_transition"
/// in the item JSON): detects visibility changes and returns the item's
/// (opacity, offset) while its transition runs. Fade and cut are exact;
/// slide/swipe move the item in/out; other transitions fade.
fn item_anim(
    scene: &str,
    id: i64,
    visible: bool,
    extra: &serde_json::Map<String, serde_json::Value>,
    canvas: (u32, u32),
) -> Option<(f32, (f32, f32))> {
    let key = (scene.to_string(), id);
    let prev = ITEM_VIS.with(|v| v.borrow_mut().insert(key.clone(), visible));
    if prev.is_some_and(|p| p != visible) {
        let t = extra.get(if visible {
            "show_transition"
        } else {
            "hide_transition"
        });
        let tid = t
            .and_then(|t| t.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !tid.is_empty() && tid != "cut_transition" {
            let dur = t
                .and_then(|t| t.get("duration"))
                .and_then(|v| v.as_u64())
                .filter(|d| *d > 0)
                .unwrap_or(300);
            let dir = matches!(tid, "slide_transition" | "swipe_transition").then(|| {
                let d = t
                    .and_then(|t| t.get("transition"))
                    .and_then(|s| s.get("direction"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("left");
                match d {
                    "right" => (-1.0, 0.0),
                    "up" => (0.0, 1.0),
                    "down" => (0.0, -1.0),
                    _ => (1.0, 0.0),
                }
            });
            ITEM_ANIMS.with(|a| {
                a.borrow_mut().insert(
                    key.clone(),
                    ItemAnim {
                        show: visible,
                        start: now_ns(),
                        dur: dur * 1_000_000,
                        dir,
                    },
                );
            });
        } else {
            ITEM_ANIMS.with(|a| a.borrow_mut().remove(&key));
        }
    }
    ITEM_ANIMS.with(|a| {
        let mut a = a.borrow_mut();
        let an = a.get(&key)?;
        let p = ((now_ns() - an.start) as f64 / an.dur.max(1) as f64) as f32;
        if p >= 1.0 || an.show != visible {
            a.remove(&key);
            return None;
        }
        let alpha = if an.show { p } else { 1.0 - p };
        let off = match an.dir {
            Some((dx, dy)) => {
                // show: comes in moving along dir; hide: leaves along -dir... OBS slides keep the direction
                let k = if an.show { 1.0 - p } else { -p };
                (dx * k * canvas.0 as f32, dy * k * canvas.1 as f32)
            }
            None => (0.0, 0.0),
        };
        Some((if an.dir.is_some() { 1.0 } else { alpha }, off))
    })
}

/// Update transforms and flatten a scene, recursing into nested scenes.
#[allow(clippy::too_many_arguments)]
fn flatten(
    c: &mut SceneCollection,
    scene: &str,
    parent: Affine2,
    opacity: f32,
    sizes: &HashMap<String, (u32, u32)>,
    canvas: (u32, u32),
    depth: u32,
    out: &mut Vec<Flat>,
) {
    if depth > 8 {
        return;
    }
    let Some(sc) = c.scenes.iter().position(|s| s.name == scene) else {
        return;
    };
    let n = c.scenes[sc].items.len();
    for idx in 0..n {
        let (src_name, visible, anim) = {
            let it = &c.scenes[sc].items[idx];
            (
                it.source.clone(),
                it.visible,
                item_anim(scene, it.id, it.visible, &it.extra, canvas),
            )
        };
        let Some(src) = c.source(&src_name).cloned() else {
            continue;
        };
        let filters = video_filters(&src);
        let (w, h) = match src.kind {
            SourceKind::Scene | SourceKind::Group => canvas,
            _ if src.id.starts_with("color_source") => (
                src.setting_i64("width").unwrap_or(canvas.0 as i64).max(1) as u32,
                src.setting_i64("height").unwrap_or(canvas.1 as i64).max(1) as u32,
            ),
            _ => sizes
                .get(&src_name)
                .map(|&(w, h)| filtered_size(&filters, w, h))
                .unwrap_or((0, 0)),
        };
        let it = &mut c.scenes[sc].items[idx];
        if it.needs_update(w, h) || it.box_scale == obsr_core::Vec2::ZERO {
            it.update_transform(w, h);
        }
        if (!visible && anim.is_none()) || !src.enabled {
            continue;
        }
        let (anim_alpha, anim_off) = anim.unwrap_or((1.0, (0.0, 0.0)));
        let opacity = opacity * anim_alpha;
        // An input that has not produced a frame yet has size 0. It must still be
        // listed so the graphics thread creates it (otherwise captures, cameras,
        // images and text never start); it is simply not drawn until it has a frame.
        if (w == 0 || h == 0) && !is_input_id(&src.id) {
            continue;
        }
        let transform = it
            .draw_transform
            .then(parent)
            .translate(anim_off.0, anim_off.1);
        let crop = it.total_crop();
        let (filter, blend) = (it.scale_filter, it.blend);
        let srgb = it.extra.get("blend_method").and_then(|v| v.as_str()) != Some("srgb_off");
        match src.kind {
            SourceKind::Scene | SourceKind::Group => {
                flatten(
                    c,
                    &src_name,
                    transform,
                    opacity,
                    sizes,
                    canvas,
                    depth + 1,
                    out,
                );
            }
            _ => {
                let color = src.id.starts_with("color_source").then(|| {
                    let def = if src.id == "color_source" {
                        0xFFFFFFFFu32 as i64
                    } else {
                        0xFFD1D1D1u32 as i64
                    };
                    (
                        obsr_core::video_filters::rgba_from_obs(
                            src.setting_i64("color").unwrap_or(def) as u32,
                        ),
                        w,
                        h,
                    )
                });
                out.push(Flat {
                    settings_key: serde_json::to_string(&src.settings).unwrap_or_default(),
                    source: src_name,
                    source_id: src.id.clone(),
                    transform,
                    crop,
                    filter,
                    blend,
                    srgb,
                    opacity,
                    color,
                    filters,
                });
            }
        }
    }
}

/// Inputs that produce textures, by OBS source id.
fn create_input(
    dev: &Device,
    name: &str,
    id: &str,
    settings: &serde_json::Map<String, serde_json::Value>,
) -> Option<Box<dyn VideoInput>> {
    match id {
        "game_capture" => Some(Box::new(crate::game_capture::GameCapture::new(
            dev, settings, 60, 1,
        ))),
        "monitor_capture" | "window_capture" => {
            let cursor = settings
                .get("capture_cursor")
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
                && settings
                    .get("cursor")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
            let target = if id == "monitor_capture" {
                capture::resolve_monitor(settings).map(|m| CaptureTarget::Monitor(m.handle))
            } else {
                settings
                    .get("window")
                    .and_then(|v| v.as_str())
                    .and_then(capture::find_window)
                    .map(|w| CaptureTarget::Window(w.hwnd))
            };
            let Some(target) = target else {
                log::warn!("capture: no monitor/window matches the settings of {id}");
                return None;
            };
            let target_fallback = match &target {
                CaptureTarget::Monitor(h) => Some(CaptureTarget::Monitor(*h)),
                CaptureTarget::Window(h) => Some(CaptureTarget::Window(*h)),
                CaptureTarget::Item(_) => None,
            };
            // OBS' "method": display 0 auto / 1 DXGI / 2 WGC, window 0 auto / 1 BitBlt / 2 WGC
            let method = settings.get("method").and_then(|v| v.as_i64()).unwrap_or(0);
            match (&target, method) {
                (CaptureTarget::Monitor(h), 1) => {
                    match crate::capture_alt::DxgiDuplication::start(dev, *h, cursor) {
                        Ok(c) => return Some(Box::new(c)),
                        Err(e) => log::warn!("capture: DXGI duplication failed ({e}), using WGC"),
                    }
                }
                (CaptureTarget::Window(h), 1) => {
                    return Some(Box::new(crate::capture_alt::BitBltCapture::start(
                        dev, *h, cursor,
                    )));
                }
                _ => {}
            }
            match WgcCapture::start(dev, target, cursor) {
                Ok(c) => Some(Box::new(c)),
                Err(e) => {
                    log::warn!("capture: {e}");
                    // WGC unavailable (old Windows / blocked): fall back like OBS' "auto"
                    match target_fallback {
                        Some(CaptureTarget::Monitor(h)) => {
                            crate::capture_alt::DxgiDuplication::start(dev, h, cursor)
                                .ok()
                                .map(|c| Box::new(c) as Box<dyn VideoInput>)
                        }
                        Some(CaptureTarget::Window(h)) => Some(Box::new(
                            crate::capture_alt::BitBltCapture::start(dev, h, cursor),
                        )),
                        Some(CaptureTarget::Item(_)) | None => None,
                    }
                }
            }
        }
        "image_source" => Some(Box::new(ImageSource::new(dev, settings))),
        "browser_source" => Some(Box::new(crate::browser::BrowserSource::new(
            dev, name, settings,
        ))),
        "decklink-input" => Some(Box::new(crate::decklink::DeckLinkSource::new(
            dev, name, settings,
        ))),
        id if id.starts_with("text_gdiplus") || id.starts_with("text_ft2_source") => {
            Some(Box::new(TextSource::new(dev, settings)))
        }
        "dshow_input" => Some(Box::new(Camera::start(dev, settings))),
        "ffmpeg_source" => Some(Box::new(MediaSource::new(dev, name, settings))),
        "slideshow" | "slideshow_v2" => Some(Box::new(Slideshow::new(dev, settings))),
        _ => None,
    }
}

fn is_input_id(id: &str) -> bool {
    matches!(
        id,
        "monitor_capture"
            | "window_capture"
            | "game_capture"
            | "image_source"
            | "browser_source"
            | "decklink-input"
            | "dshow_input"
            | "ffmpeg_source"
            | "slideshow"
            | "slideshow_v2"
    ) || id.starts_with("text_gdiplus")
        || id.starts_with("text_ft2_source")
}

type Frame = (ID3D11Texture2D, u32, u32, AlphaMode);

fn draw_list<'a>(flat: &'a [Flat], frames: &'a HashMap<String, Frame>) -> Vec<DrawItem<'a>> {
    flat.iter()
        .filter(|f| f.opacity > 0.0)
        .filter_map(|f| {
            let (source, alpha) = if let Some((rgba, w, h)) = f.color {
                (
                    DrawSource::Color {
                        rgba,
                        width: w,
                        height: h,
                    },
                    AlphaMode::Straight,
                )
            } else {
                let (t, w, h, pm) = frames.get(&f.source)?;
                (
                    DrawSource::Texture {
                        texture: t,
                        width: *w,
                        height: *h,
                    },
                    *pm,
                )
            };
            Some(DrawItem {
                source,
                transform: f.transform,
                crop: f.crop,
                filter: f.filter,
                blend: f.blend,
                srgb: f.srgb,
                opacity: f.opacity,
                alpha,
            })
        })
        .collect()
}

fn graphics_thread(shared: &Shared) -> windows::core::Result<()> {
    crate::wasapi::com_init();
    let dev = Device::new()?;
    let p = shared.profile.lock().clone();
    let canvas = (p.base_width, p.base_height);
    let output = (p.output_width, p.output_height);
    let mut comp = Compositor::new(&dev, canvas, output)?;
    // Rec. 2100 + P010: HDR canvas and 10-bit output (decided at start, like OBS' video reset)
    let hdr = p.is_hdr();
    if hdr {
        comp.set_hdr(Some(crate::compositor::HdrMode {
            pq: p.color_space == "2100PQ",
            sdr_white: p.sdr_white as f32,
            peak: p.hdr_peak as f32,
        }))?;
        comp.set_display_white(crate::capture::hdr_sdr_white());
        log::info!("video: HDR ({})", p.color_space);
        shared.hdr_active.store(true, Ordering::Relaxed);
    }
    let video = Arc::new(VideoOutput::open(VideoOutputInfo {
        name: "main".into(),
        format: if hdr {
            VideoFormat::P010
        } else {
            VideoFormat::Nv12
        },
        width: output.0,
        height: output.1,
        fps_num: p.fps_num,
        fps_den: p.fps_den,
        cache_size: 6,
    }));
    *shared.video.lock() = Some(video.clone());
    let interval = video.info().frame_time_ns();
    let mut inputs: HashMap<String, (String, Option<Box<dyn VideoInput>>)> = HashMap::new();
    let mut encoders: HashMap<OutputKind, crate::nvenc::NvencEncoder> = HashMap::new();
    let mut packets: Vec<(Vec<u8>, u64)> = Vec::new();
    let start_time = now_ns();
    let mut next = now_ns();
    let mut frame_count = 0u64;
    let mut fps_t0 = now_ns();
    let mut last_stream_bytes = 0u64;
    let mut last_preview = 0u64;
    let mut mv_index = 0usize;
    let mut stinger: Option<(String, MediaSource)> = None;
    let mut matte_src: Option<MediaSource> = None;
    let mut preview_serial = 0u64;

    while !shared.stop.load(Ordering::Relaxed) {
        sleep_until_ns(next);
        let frame_ts = next;
        // video_sleep: count frames we fell behind as duplicates
        let now = now_ns();
        let mut count = 1;
        next += interval;
        while next <= now {
            next += interval;
            count += 1;
        }
        let t0 = now_ns();
        let time_s = (t0 - start_time) as f32 / 1e9;
        let studio = shared.studio_mode.load(Ordering::Relaxed);

        // ---- current raw frames of all inputs
        let mut raw: HashMap<String, Frame> = HashMap::new();
        for (name, (_, inp)) in inputs.iter_mut() {
            if let Some(f) = inp.as_mut().and_then(|i| i.frame()) {
                raw.insert(name.clone(), f);
            }
        }
        let sizes: HashMap<String, (u32, u32)> =
            raw.iter().map(|(k, f)| (k.clone(), (f.1, f.2))).collect();

        // ---- snapshot scene(s) to draw
        let (mut prog, mut a, mut b, mut studio_flat) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let multiview = shared.multiview.load(Ordering::Relaxed);
        let (mut mv_flat, mut mv_all) = (Vec::new(), Vec::new());
        let view_reqs: Vec<(u64, ViewTarget, u32)> = shared.views.lock().clone();
        let shot_reqs: Vec<(ViewTarget, PathBuf)> = std::mem::take(&mut *shared.screenshots.lock());
        let mut view_flats: Vec<(u64, Vec<Flat>, u32)> = Vec::new();
        let mut shot_flats: Vec<(ViewTarget, PathBuf, Vec<Flat>, (u32, u32))> = Vec::new();
        let mut mv_scene = String::new();
        let mut trans: Option<(TransitionKind, f32)> = None;
        {
            let mut c = shared.collection.lock();
            let program = c.current_program_scene.clone();
            let mut tr = shared.transition.lock();
            if let Some(t) = tr.as_ref() {
                let progress = t.manual.unwrap_or(
                    ((now_ns() - t.start) as f64 / t.duration.max(1) as f64).min(1.0) as f32,
                );
                if progress >= 1.0 && t.manual.is_none() {
                    *tr = None;
                } else {
                    let (from, to) = (t.from.clone(), t.to.clone());
                    trans = Some((t.kind.clone(), progress));
                    flatten(
                        &mut c,
                        &from,
                        Affine2::IDENTITY,
                        1.0,
                        &sizes,
                        canvas,
                        0,
                        &mut a,
                    );
                    flatten(
                        &mut c,
                        &to,
                        Affine2::IDENTITY,
                        1.0,
                        &sizes,
                        canvas,
                        0,
                        &mut b,
                    );
                }
            }
            if trans.is_none() {
                flatten(
                    &mut c,
                    &program,
                    Affine2::IDENTITY,
                    1.0,
                    &sizes,
                    canvas,
                    0,
                    &mut prog,
                );
            }
            if multiview && !c.scene_order.is_empty() {
                let order = c.scene_order.clone();
                mv_index = (mv_index + 1) % order.len();
                mv_scene = order[mv_index].clone();
                // OBS keeps every scene's sources active while a multiview is open
                for sc in &order {
                    let mut tmp = Vec::new();
                    flatten(
                        &mut c,
                        sc,
                        Affine2::IDENTITY,
                        1.0,
                        &sizes,
                        canvas,
                        0,
                        &mut tmp,
                    );
                    if *sc == mv_scene {
                        mv_flat = tmp;
                    } else {
                        mv_all.extend(tmp);
                    }
                }
            }
            for (id, t, max_w) in &view_reqs {
                let mut v = Vec::new();
                flatten_view(&mut c, t, &sizes, canvas, true, &mut v);
                view_flats.push((*id, v, *max_w));
            }
            for (t, path) in shot_reqs {
                let mut v = Vec::new();
                let size = flatten_view(&mut c, &t, &sizes, canvas, false, &mut v);
                shot_flats.push((t, path, v, size));
            }
            if studio {
                let ps = c.current_scene.clone();
                flatten(
                    &mut c,
                    &ps,
                    Affine2::IDENTITY,
                    1.0,
                    &sizes,
                    canvas,
                    0,
                    &mut studio_flat,
                );
            }
        }

        // ---- sync inputs (create/destroy as sources appear/disappear)
        {
            let all = prog
                .iter()
                .chain(&a)
                .chain(&b)
                .chain(&studio_flat)
                .chain(&mv_all)
                .chain(&mv_flat)
                .chain(view_flats.iter().flat_map(|v| v.1.iter()))
                .chain(shot_flats.iter().flat_map(|v| v.2.iter()));
            let wanted: HashMap<&str, &Flat> = all
                .filter(|f| is_input_id(&f.source_id))
                .map(|f| (f.source.as_str(), f))
                .collect();
            inputs.retain(|k, _| wanted.contains_key(k.as_str()));
            for (name, f) in &wanted {
                if inputs
                    .get(*name)
                    .map(|(key, _)| key != &f.settings_key)
                    .unwrap_or(true)
                {
                    let settings: serde_json::Map<String, serde_json::Value> =
                        serde_json::from_str(&f.settings_key).unwrap_or_default();
                    inputs.insert(
                        name.to_string(),
                        (
                            f.settings_key.clone(),
                            create_input(&dev, name, &f.source_id, &settings),
                        ),
                    );
                }
            }
        }

        // ---- video filters (once per source per frame)
        let mut frames: HashMap<String, Frame> = HashMap::new();
        for f in prog
            .iter()
            .chain(&a)
            .chain(&b)
            .chain(&studio_flat)
            .chain(&mv_flat)
        {
            if frames.contains_key(&f.source) {
                continue;
            }
            let Some((t, w, h, pm)) = raw.get(&f.source) else {
                continue;
            };
            if f.filters.is_empty() {
                frames.insert(f.source.clone(), (t.clone(), *w, *h, *pm));
            } else {
                let (ft, fw, fh) = comp.apply_filters(&f.source, t, *w, *h, &f.filters, time_s)?;
                frames.insert(f.source.clone(), (ft, fw, fh, *pm));
            }
        }

        // ---- draw program (with transition) and studio preview
        if let Some((
            TransitionKind::Stinger {
                path,
                point,
                matte: Some((layout, mpath, invert)),
            },
            t,
        )) = &trans
        {
            // track matte: the matte mixes the two scenes, the color part goes on top
            if stinger.as_ref().map(|s| &s.0 != path).unwrap_or(true) {
                let mut settings = serde_json::Map::new();
                settings.insert("local_file".into(), path.clone().into());
                stinger = Some((
                    path.clone(),
                    MediaSource::new(&dev, STINGER_SOURCE, &settings),
                ));
                matte_src = (*layout == 2 && !mpath.is_empty()).then(|| {
                    let mut ms = serde_json::Map::new();
                    ms.insert("local_file".into(), mpath.clone().into());
                    ms.insert("is_track_matte".into(), true.into());
                    MediaSource::new(&dev, "__stinger_matte__", &ms)
                });
            }
            let _ = (point, t);
            let overlay = stinger.as_mut().and_then(|s| s.1.frame());
            let matte_frame = if *layout == 2 {
                matte_src.as_mut().and_then(|m| m.frame())
            } else {
                overlay.clone()
            };
            comp.render_scene(Canvas::TransA, &draw_list(&a, &frames))?;
            comp.render_scene(Canvas::TransB, &draw_list(&b, &frames))?;
            let uv = match layout {
                0 => [0.5, 0.0, 0.5, 1.0],
                1 => [0.0, 0.5, 1.0, 0.5],
                _ => [0.0, 0.0, 1.0, 1.0],
            };
            match &matte_frame {
                Some((m, _, _, _)) => comp.stinger_matte(m, uv, *invert)?,
                None => comp.render_scene(Canvas::Program, &draw_list(&a, &frames))?,
            }
            if let (Some((tex, w, h, alpha)), true) = (&overlay, *layout != 3) {
                let (cw, ch, crop) = match layout {
                    0 => (
                        *w / 2,
                        *h,
                        Crop {
                            left: 0,
                            top: 0,
                            right: *w - *w / 2,
                            bottom: 0,
                        },
                    ),
                    1 => (
                        *w,
                        *h / 2,
                        Crop {
                            left: 0,
                            top: 0,
                            right: 0,
                            bottom: *h - *h / 2,
                        },
                    ),
                    _ => (*w, *h, Crop::default()),
                };
                comp.draw_over(
                    Canvas::Program,
                    &[DrawItem {
                        source: DrawSource::Texture {
                            texture: tex,
                            width: *w,
                            height: *h,
                        },
                        transform: Affine2::IDENTITY.scale(
                            canvas.0 as f32 / cw.max(1) as f32,
                            canvas.1 as f32 / ch.max(1) as f32,
                        ),
                        crop,
                        filter: ScaleFilter::Bilinear,
                        blend: BlendType::Normal,
                        srgb: false,
                        opacity: 1.0,
                        alpha: *alpha,
                    }],
                )?;
            }
        } else if let Some((TransitionKind::Stinger { path, point, .. }, t)) = &trans {
            matte_src = None;
            if stinger.as_ref().map(|s| &s.0 != path).unwrap_or(true) {
                let mut settings = serde_json::Map::new();
                settings.insert("local_file".into(), path.clone().into());
                stinger = Some((
                    path.clone(),
                    MediaSource::new(&dev, STINGER_SOURCE, &settings),
                ));
            }
            let overlay = stinger.as_mut().and_then(|s| s.1.frame());
            let mut items = draw_list(if t < point { &a } else { &b }, &frames);
            if let Some((tex, w, h, alpha)) = &overlay {
                items.push(DrawItem {
                    source: DrawSource::Texture {
                        texture: tex,
                        width: *w,
                        height: *h,
                    },
                    transform: Affine2::IDENTITY
                        .scale(canvas.0 as f32 / *w as f32, canvas.1 as f32 / *h as f32),
                    crop: Crop::default(),
                    filter: ScaleFilter::Bilinear,
                    blend: BlendType::Normal,
                    srgb: true,
                    opacity: 1.0,
                    alpha: *alpha,
                });
            }
            comp.render_scene(Canvas::Program, &items)?;
            comp.release_transition();
        } else if let Some((kind, t)) = &trans {
            stinger = None;
            matte_src = None;
            comp.render_scene(Canvas::TransA, &draw_list(&a, &frames))?;
            comp.render_scene(Canvas::TransB, &draw_list(&b, &frames))?;
            comp.transition(kind, *t)?;
        } else {
            stinger = None;
            matte_src = None;
            comp.render_scene(Canvas::Program, &draw_list(&prog, &frames))?;
            comp.release_transition();
        }
        if studio {
            comp.render_scene(Canvas::Studio, &draw_list(&studio_flat, &frames))?;
        } else {
            comp.release_studio();
        }
        if multiview && !mv_scene.is_empty() {
            comp.render_scene(Canvas::Multiview, &draw_list(&mv_flat, &frames))?;
            let (w, h, rgba) = comp.preview(Canvas::Multiview, 384)?;
            let mut th = shared.thumbs.lock();
            let serial = th.get(&mv_scene).map(|f| f.serial + 1).unwrap_or(1);
            th.insert(
                mv_scene.clone(),
                PreviewFrame {
                    width: w,
                    height: h,
                    rgba,
                    serial,
                },
            );
        } else if !multiview {
            comp.release_multiview();
            let mut th = shared.thumbs.lock();
            if !th.is_empty() {
                th.clear(); // MEMORY
            }
        }
        // ---- projectors (<= 30 fps) and screenshots
        let view_due = now_ns() - last_preview >= 33_000_000;
        if !view_flats.is_empty() && view_due {
            let mut out = shared.view_frames.lock();
            out.retain(|k, _| view_flats.iter().any(|v| v.0 == *k));
            drop(out);
            for (id, flat, max_w) in &view_flats {
                comp.render_scene(Canvas::View, &draw_list(flat, &frames))?;
                let (w, h, rgba) = comp.preview(Canvas::View, *max_w)?;
                let mut out = shared.view_frames.lock();
                let serial = out.get(id).map(|f| f.serial + 1).unwrap_or(1);
                out.insert(
                    *id,
                    PreviewFrame {
                        width: w,
                        height: h,
                        rgba,
                        serial,
                    },
                );
            }
        }
        for (t, path, flat, (sw, sh)) in &shot_flats {
            let r = (|| -> Result<(), String> {
                let canvas = match t {
                    ViewTarget::Program => Canvas::Program,
                    ViewTarget::Preview if studio => Canvas::Studio,
                    ViewTarget::Preview => Canvas::Program,
                    _ => {
                        comp.render_scene(Canvas::View, &draw_list(flat, &frames))
                            .map_err(|e| e.to_string())?;
                        Canvas::View
                    }
                };
                let full = comp.canvas_size().0;
                let (w, h, rgba) = comp.preview(canvas, full).map_err(|e| e.to_string())?;
                let (cw, ch) = ((*sw).clamp(1, w), (*sh).clamp(1, h));
                let mut img = image::RgbaImage::new(cw, ch);
                for y in 0..ch {
                    let row = &rgba[(y * w * 4) as usize..((y * w + cw) * 4) as usize];
                    for (x, px) in row.chunks_exact(4).enumerate() {
                        img.put_pixel(x as u32, y, image::Rgba([px[0], px[1], px[2], px[3]]));
                    }
                }
                if let Some(d) = path.parent() {
                    let _ = std::fs::create_dir_all(d);
                }
                img.save(path).map_err(|e| e.to_string())
            })();
            shared.messages.lock().push(match r {
                Ok(()) => format!("スクリーンショットを保存しました: {}", path.display()),
                Err(e) => format!("スクリーンショットを保存できません: {e}"),
            });
        }
        if view_flats.is_empty() && shot_flats.is_empty() {
            comp.release_view();
            let mut vf = shared.view_frames.lock();
            if !vf.is_empty() {
                vf.clear();
            }
        }
        let live: Vec<ID3D11Texture2D> = raw.values().map(|f| f.0.clone()).collect();
        drop(frames);
        comp.trim_cache(&live);
        {
            let p = shared.profile.lock();
            comp.set_color(
                crate::compositor::ColorSpace::from_obs(&p.color_space),
                p.full_range,
            );
            comp.set_scale_type(&p.scale_type);
            // HDR levels can change live; HDR on/off needs a restart (video reset)
            if comp.is_hdr() && p.is_hdr() {
                let _ = comp.set_hdr(Some(crate::compositor::HdrMode {
                    pq: p.color_space == "2100PQ",
                    sdr_white: p.sdr_white as f32,
                    peak: p.hdr_peak as f32,
                }));
            }
            drop(p);
            if frame_count % 300 == 0 {
                comp.set_display_white(crate::capture::hdr_sdr_white());
            }
        }
        comp.convert_output();
        // ---- HDR preview (scRGB swap chain on the preview window)
        {
            let req = shared.hdr_preview.lock().clone();
            let r = match &req {
                Some((h, w, hh, img, shapes)) => {
                    comp.present_hdr_preview(Some((*h, *w, *hh)), *img, shapes)
                }
                None => comp.present_hdr_preview(None, [0.0; 4], &[]),
            };
            if let Err(e) = r {
                log::warn!("HDR preview: {e}");
                *shared.hdr_preview.lock() = None;
            }
        }
        // ---- NVENC texture encoding (one session per output)
        #[allow(clippy::type_complexity)]
        let enc_outs: Vec<(
            OutputKind,
            crate::nvenc::Codec,
            Arc<FfmpegOutput>,
            obsr_core::profile::OutputPlan,
        )> = shared
            .outputs
            .lock()
            .iter()
            .filter_map(|(k, o)| o.nvenc.map(|c| (*k, c, o.out.clone(), o.plan.clone())))
            .collect();
        encoders.retain(|k, _| enc_outs.iter().any(|(ek, _, _, _)| ek == k));
        if let Some(tex) = comp.convert_nv12(!enc_outs.is_empty())? {
            for (kind, codec, out, plan) in &enc_outs {
                if !encoders.contains_key(kind) {
                    let p = shared.profile.lock().clone();
                    let settings = crate::nvenc::EncoderSettings {
                        codec: *codec,
                        width: output.0,
                        height: output.1,
                        fps_num: p.fps_num,
                        fps_den: p.fps_den,
                        bitrate_kbps: plan.bitrate,
                        gop: (if plan.keyint_sec == 0 {
                            2
                        } else {
                            plan.keyint_sec
                        }) * p.fps_num
                            / p.fps_den.max(1),
                        rate_control: plan.rate_control.clone(),
                        cqp: plan.cqp,
                        preset: plan.preset.trim_start_matches('p').parse().unwrap_or(5),
                        profile: plan.profile.clone(),
                        bframes: plan.bframes,
                        hdr: comp.is_hdr().then(|| p.color_space == "2100PQ"),
                    };
                    match crate::nvenc::NvencEncoder::new(&dev.device, &settings) {
                        Ok(e) => {
                            log::info!(
                                "NVENC {codec:?} {}x{} {} kbps ({:?})",
                                output.0,
                                output.1,
                                plan.bitrate,
                                kind
                            );
                            encoders.insert(*kind, e);
                        }
                        Err(e) => {
                            out.fail(&e);
                            continue;
                        }
                    }
                }
                let enc = encoders.get_mut(kind).unwrap();
                if out.paused.load(Ordering::Relaxed) {
                    // resume with a keyframe: the frames in between are never sent
                    enc.force_idr = true;
                    continue;
                }
                // duplicate frames we fell behind on, like video-io does
                for _ in 0..count {
                    packets.clear();
                    match enc.encode_frames(&tex, &mut packets) {
                        Ok(()) => {
                            for (data, pts) in &packets {
                                if !data.is_empty() {
                                    out.write_encoded_pts(data, *pts);
                                }
                            }
                        }
                        Err(e) => {
                            out.fail(&e);
                            break;
                        }
                    }
                }
            }
        }

        let rawactive = video.raw_active();
        comp.download(rawactive, |y, uv| {
            if let Some(l) = video.lock_frame(count, frame_ts) {
                {
                    let mut f = l.frame();
                    f.data[0].copy_from_slice(y);
                    f.data[1].copy_from_slice(uv);
                }
                l.unlock();
            }
        })?;

        // ---- previews (<= 30 fps)
        if now_ns() - last_preview >= 33_000_000 && shared.preview_enabled.load(Ordering::Relaxed) {
            last_preview = now_ns();
            preview_serial += 1;
            let (w, h, rgba) = comp.preview(Canvas::Program, 960)?;
            *shared.preview.lock() = PreviewFrame {
                width: w,
                height: h,
                rgba,
                serial: preview_serial,
            };
            if studio {
                let (w, h, rgba) = comp.preview(Canvas::Studio, 960)?;
                *shared.studio_preview.lock() = PreviewFrame {
                    width: w,
                    height: h,
                    rgba,
                    serial: preview_serial,
                };
            }
        }

        // ---- stats
        frame_count += 1;
        let render_ms = (now_ns() - t0) as f64 / 1e6;
        let el = now_ns() - fps_t0;
        if el >= 1_000_000_000 {
            // never hold the stats lock while taking the mixer lock (deadlock with the UI)
            let mixer_bytes = shared
                .mixer
                .lock()
                .as_ref()
                .map(|m| m.allocated_bytes())
                .unwrap_or(0);
            let stream_bytes = shared
                .outputs
                .lock()
                .get(&OutputKind::Streaming)
                .map(|o| {
                    o.out
                        .bytes_written
                        .load(std::sync::atomic::Ordering::Relaxed)
                })
                .unwrap_or(0);
            let mut st = shared.stats.lock();
            st.stream_kbps =
                stream_bytes.saturating_sub(last_stream_bytes) * 8 * 1_000_000 / el.max(1);
            last_stream_bytes = stream_bytes;
            st.fps = frame_count as f64 * 1e9 / el as f64;
            st.render_ms = render_ms;
            st.skipped_frames = video.skipped_frames();
            st.total_frames = video.total_frames();
            st.core_bytes = video.allocated_bytes() + mixer_bytes;
            frame_count = 0;
            fps_t0 = now_ns();
        }
        // drop outputs whose ffmpeg died
        let dead: Vec<OutputKind> = shared
            .outputs
            .lock()
            .iter()
            .filter(|(_, o)| o.out.failed())
            .map(|(k, _)| *k)
            .collect();
        for k in dead {
            let detail = shared
                .outputs
                .lock()
                .get(&k)
                .map(|o| o.out.error_text())
                .unwrap_or_default();
            stop_output(shared, k);
            // Advanced → 自動的に再接続
            if k == OutputKind::Streaming {
                let p = shared.profile.lock();
                if p.reconnect {
                    let mut r = shared.reconnect.lock();
                    let attempt = r.map(|x| x.1).unwrap_or(0) + 1;
                    if attempt <= p.max_retries {
                        *r = Some((
                            now_ns() + p.retry_delay.max(1) as u64 * 1_000_000_000,
                            attempt,
                        ));
                        shared.messages.lock().push(format!(
                            "配信が切断されました。{} 秒後に再接続します（{}/{}）: {detail}",
                            p.retry_delay.max(1),
                            attempt,
                            p.max_retries
                        ));
                        continue;
                    }
                    *r = None;
                }
            }
            let what = match k {
                OutputKind::Recording => "録画が停止しました",
                OutputKind::Streaming => "配信が切断されました",
                OutputKind::ReplayBuffer => "リプレイバッファが停止しました",
            };
            log::error!("{what}: {detail}");
            shared.stats.lock().last_error = Some(format!("{what}（ffmpeg）: {detail}"));
            shared.messages.lock().push(format!("{what}: {detail}"));
        }
    }
    *shared.video.lock() = None;
    Ok(())
}

// ------------------------------------------------------------------ audio

/// Audio sources that should be captured now: global devices always, scene
/// sources when they are in the program scene.
/// Audio endpoint for a video capture device (dshow_input). Cached: the
/// audio thread asks every sync tick and enumerating endpoints is slow.
fn dshow_audio_endpoint(s: &obsr_core::Source) -> Option<String> {
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Option<String>)>>> = OnceLock::new();
    if s.settings.get("audio_output_mode").and_then(|v| v.as_i64()) == Some(2) {
        return None;
    }
    if s.settings
        .get("use_custom_audio_device")
        .and_then(|v| v.as_bool())
        == Some(true)
    {
        return s
            .setting_str("audio_device_id")
            .filter(|v| !v.is_empty())
            .map(String::from);
    }
    let video = s.setting_str("video_device_id").unwrap_or("").to_string();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((t, r)) = cache.lock().get(&video) {
        if t.elapsed() < Duration::from_secs(10) {
            return r.clone();
        }
    }
    let name = video.split(':').next().unwrap_or("").trim().to_lowercase();
    let key: String = name.split_whitespace().next().unwrap_or("").to_string();
    let r = if name.len() < 3 {
        None
    } else {
        crate::wasapi::devices(false)
            .into_iter()
            .find(|d| {
                let n = d.name.to_lowercase();
                n.contains(&name) || (key.len() >= 4 && n.contains(&key))
            })
            .map(|d| d.id)
    };
    cache.lock().insert(video, (Instant::now(), r.clone()));
    r
}

fn active_audio_sources(c: &SceneCollection) -> Vec<obsr_core::Source> {
    let mut out: Vec<obsr_core::Source> = c.global_audio.iter().map(|(_, s)| s.clone()).collect();
    fn walk(c: &SceneCollection, scene: &str, depth: u32, out: &mut Vec<obsr_core::Source>) {
        if depth > 8 {
            return;
        }
        let Some(sc) = c.scene(scene) else { return };
        for it in &sc.items {
            if !it.visible {
                continue;
            }
            let Some(s) = c.source(&it.source) else {
                continue;
            };
            match s.kind {
                SourceKind::Scene | SourceKind::Group => walk(c, &s.name, depth + 1, out),
                _ if s.has_audio() && !out.iter().any(|o| o.name == s.name) => out.push(s.clone()),
                _ => {}
            }
        }
    }
    walk(c, &c.current_program_scene, 0, &mut out);
    out
}

/// Settings → Audio → low latency buffering mode (LowLatencyAudioBuffering; takes effect at start).
pub static LOW_LATENCY_AUDIO: AtomicBool = AtomicBool::new(false);
/// Current total audio buffering (ms), shown in the stats dock.
pub static AUDIO_BUFFER_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn audio_thread(shared: &Arc<Shared>) {
    crate::wasapi::com_init();
    let p = shared.profile.lock().clone();
    let mut mixer = AudioMixer::new(p.sample_rate, p.channels);
    // ~3 ticks of buffering so device packets arrive before we mix them
    // (about half of that in low latency mode, which may crackle with some devices)
    let low_latency = LOW_LATENCY_AUDIO.load(Ordering::Relaxed);
    let mut latency_ns: u64 = if LOW_LATENCY_AUDIO.load(Ordering::Relaxed) {
        32_000_000
    } else {
        64_000_000
    };
    AUDIO_BUFFER_MS.store(latency_ns / 1_000_000, Ordering::Relaxed);
    mixer.set_start_time(now_ns().saturating_sub(latency_ns));
    *shared.mixer.lock() = Some(mixer);
    let tick = shared.mixer.lock().as_ref().unwrap().tick_duration_ns();
    let mut tick_end = now_ns().saturating_sub(latency_ns) + tick;
    let mut caps: HashMap<String, (String, WasapiCapture)> = HashMap::new();
    // media sources: audio session generation already connected to the mixer
    let mut media_sinks: HashMap<String, u64> = HashMap::new();
    let mut monitor: Option<(String, WasapiRender)> = None;
    let mut sync_counter = 0u32;
    let rate = p.sample_rate;

    while !shared.stop.load(Ordering::Relaxed) {
        sleep_until_ns(tick_end + latency_ns);
        tick_end += tick;

        // every ~100 ms: sync capture set and per-source settings
        sync_counter += 1;
        if sync_counter % 5 == 1 {
            let mut wanted = active_audio_sources(&shared.collection.lock());
            if crate::media::player(STINGER_SOURCE).is_some() {
                wanted.push(obsr_core::Source::new("ffmpeg_source", STINGER_SOURCE));
            }
            caps.retain(|name, _| wanted.iter().any(|s| &s.name == name));
            // Captures being replaced are dropped only after the mixer lock is
            // released: their threads take that lock, so joining them while
            // holding it would deadlock (the UI froze when changing a device).
            let mut retired: Vec<WasapiCapture> = Vec::new();
            let mut mguard = shared.mixer.lock();
            let m = mguard.as_mut().unwrap();
            m.sources
                .retain(|s| wanted.iter().any(|w| w.name == s.name));
            for s in &wanted {
                let device = s.setting_str("device_id").unwrap_or("default").to_string();
                let loopback = s.id != "wasapi_input_capture";
                // application audio: the process owning the selected window
                let target = if s.id == "wasapi_process_output_capture" {
                    let w = s.setting_str("window").unwrap_or("");
                    capture::find_window(w).map(|w| {
                        let mut pid = 0u32;
                        unsafe {
                            windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                                windows::Win32::Foundation::HWND(w.hwnd as _),
                                Some(&mut pid),
                            )
                        };
                        crate::wasapi::CaptureSource::Process(pid)
                    })
                } else if s.id == "asio_input_capture" {
                    // obs-asio: "device_id" = driver, "route 0".."route 7" = input channel per output channel
                    let driver = s.setting_str("device_id").unwrap_or("").to_string();
                    let routes: Vec<i32> = (0..p.channels.max(1))
                        .map(|i| {
                            s.settings
                                .get(&format!("route {i}"))
                                .and_then(|v| v.as_i64())
                                .unwrap_or(i as i64) as i32
                        })
                        .collect();
                    (!driver.is_empty()).then(|| crate::wasapi::CaptureSource::Asio(driver, routes))
                } else if s.id == "browser_source" {
                    // obs-browser "reroute_audio": the page's audio becomes the source's audio
                    s.setting_bool("reroute_audio")
                        .unwrap_or(false)
                        .then(|| crate::browser::browser_pid(&s.name))
                        .flatten()
                        .map(crate::wasapi::CaptureSource::Process)
                } else if s.id == "dshow_input" {
                    // capture card / camera audio: the chosen endpoint, or the input
                    // endpoint named like the video device (how capture cards expose
                    // their audio to Windows)
                    dshow_audio_endpoint(s).map(|d| crate::wasapi::CaptureSource::Device(d, false))
                } else {
                    Some(crate::wasapi::CaptureSource::Device(
                        device.clone(),
                        loopback,
                    ))
                };
                let key = format!("{}|{:?}", s.id, target);
                if (s.id.starts_with("wasapi_")
                    || s.id == "dshow_input"
                    || s.id == "browser_source"
                    || s.id == "asio_input_capture")
                    && target.is_some()
                    && caps.get(&s.name).map(|(k, _)| k != &key).unwrap_or(true)
                {
                    let sh = shared.clone();
                    let name = s.name.clone();
                    let mut resampler: Option<Resampler> = None;
                    let mut buf = Vec::new();
                    let cap = WasapiCapture::start_source(
                        target.clone().unwrap(),
                        Box::new(move |ts, dev_rate, planes| {
                            let r = resampler.get_or_insert_with(|| {
                                Resampler::new(dev_rate, rate, planes.len())
                            });
                            if r.rate() != dev_rate {
                                *r = Resampler::new(dev_rate, rate, planes.len());
                            }
                            r.process(planes, &mut buf);
                            let refs: Vec<&[f32]> = buf.iter().map(|p| p.as_slice()).collect();
                            if let Some(m) = sh.mixer.lock().as_mut() {
                                if let Some(src) = m.source_mut(&name) {
                                    src.push(rate, ts, &refs);
                                }
                            }
                        }),
                    );
                    if let Some((_, old)) = caps.insert(s.name.clone(), (key, cap)) {
                        retired.push(old);
                    }
                }
                if m.source_mut(&s.name).is_none() {
                    m.sources.push(SourceAudio::new(s.name.clone(), p.channels));
                }
                let a = m.source_mut(&s.name).unwrap();
                a.volume = s.volume;
                a.muted = s.muted || shared.forced_mute.lock().contains(&s.name);
                a.mixers = s.mixers;
                a.balance = s.balance;
                a.mono = s.flags & 1 != 0;
                a.sync_offset = s.sync;
                a.monitoring = s.monitoring_type.clamp(0, 2) as u8;
                let list: Vec<(String, bool, serde_json::Map<String, serde_json::Value>)> = s
                    .filters
                    .iter()
                    .filter(|f| obsr_core::audio_filters::is_audio_filter(&f.id))
                    .map(|f| {
                        let mut set = f.settings.clone();
                        if f.id == "vst_filter" {
                            // identifies the plug-in instance across chain rebuilds
                            set.insert("__key".into(), format!("{}/{}", s.name, f.name).into());
                        }
                        (f.id.clone(), f.enabled, set)
                    })
                    .collect();
                a.filters.sync(&list, rate, p.channels);
            }
            drop(mguard);
            drop(retired);
            // Media source audio. set_audio_sink takes the player's sink lock,
            // whose holder takes the mixer lock: never call it under the mixer lock.
            media_sinks.retain(|n, _| wanted.iter().any(|s| &s.name == n));
            for s in wanted.iter().filter(|s| s.id == "ffmpeg_source") {
                let Some(player) = crate::media::player(&s.name) else {
                    continue;
                };
                let g = player.audio_generation.load(Ordering::SeqCst);
                if media_sinks.get(&s.name) == Some(&g) {
                    continue;
                }
                media_sinks.insert(s.name.clone(), g);
                let sh = shared.clone();
                let name = s.name.clone();
                let mut resampler: Option<Resampler> = None;
                let mut buf = Vec::new();
                player.set_audio_sink(Box::new(move |ts, src_rate, planes| {
                    let r = resampler
                        .get_or_insert_with(|| Resampler::new(src_rate, rate, planes.len()));
                    r.process(planes, &mut buf);
                    let refs: Vec<&[f32]> = buf.iter().map(|p| p.as_slice()).collect();
                    if let Some(m) = sh.mixer.lock().as_mut() {
                        if let Some(src) = m.source_mut(&name) {
                            src.push(rate, ts, &refs);
                        }
                    }
                }));
            }
            // DeckLink audio: same path (the card delivers it with its frames)
            for s in wanted.iter().filter(|s| s.id == "decklink-input") {
                let Some(dl) = crate::decklink::input(&s.name) else {
                    continue;
                };
                let g = dl.audio_generation.load(Ordering::SeqCst) + (1 << 40);
                if media_sinks.get(&s.name) == Some(&g) {
                    continue;
                }
                media_sinks.insert(s.name.clone(), g);
                let sh = shared.clone();
                let name = s.name.clone();
                let mut resampler: Option<Resampler> = None;
                let mut buf = Vec::new();
                dl.set_audio_sink(Box::new(move |ts, src_rate, planes| {
                    let r = resampler
                        .get_or_insert_with(|| Resampler::new(src_rate, rate, planes.len()));
                    r.process(planes, &mut buf);
                    let refs: Vec<&[f32]> = buf.iter().map(|p| p.as_slice()).collect();
                    if let Some(m) = sh.mixer.lock().as_mut() {
                        if let Some(src) = m.source_mut(&name) {
                            src.push(rate, ts, &refs);
                        }
                    }
                }));
            }
        }

        // heartbeat for diagnosing audio problems on real machines (~every 10 s)
        if sync_counter % 470 == 0 {
            let m = shared.mixer.lock();
            if let Some(m) = m.as_ref() {
                let info: Vec<String> = m
                    .sources
                    .iter()
                    .map(|s| format!("{}:{:?}", s.name, s.levels.peak_db))
                    .collect();
                log::info!(
                    "audio heartbeat: tick {sync_counter}, sources [{}], outputs {}",
                    info.join(", "),
                    shared.outputs.lock().len()
                );
            }
        }

        // mix one tick and feed outputs / monitoring
        let mut levels = HashMap::new();
        {
            let mut mguard = shared.mixer.lock();
            let m = mguard.as_mut().unwrap();
            let outs: Vec<Arc<FfmpegOutput>> = shared
                .outputs
                .lock()
                .values()
                .map(|o| o.out.clone())
                .collect();
            let channels = m.channels;
            // libobs adaptive audio buffering: late source data raises the
            // buffering in whole ticks, up to MAX_BUFFERING_TICKS (45, ~960 ms);
            // fixed in low latency mode
            let late = m.take_late_ns();
            if late > 0 && !low_latency {
                let max = tick * 45;
                let add = late.div_ceil(tick) * tick;
                let new = (latency_ns + add).min(max);
                if new > latency_ns {
                    log::info!(
                        "adding {} milliseconds of audio buffering, total audio buffering is now {} milliseconds",
                        (new - latency_ns) / 1_000_000,
                        new / 1_000_000
                    );
                    latency_ns = new;
                    crate::engine::AUDIO_BUFFER_MS.store(new / 1_000_000, Ordering::Relaxed);
                }
            }
            let mix = m.tick();
            for o in &outs {
                o.write_tracks(&mix.tracks);
            }
            match mix.monitor {
                Some(mon) => {
                    let dev = shared.monitoring_device.lock().clone();
                    if monitor.as_ref().map(|(d, _)| d != &dev).unwrap_or(true) {
                        monitor = Some((dev.clone(), WasapiRender::start(dev)));
                    }
                    if let Some((_, r)) = &monitor {
                        r.push(mon, channels, rate);
                    }
                }
                None => monitor = None, // MEMORY: close the device when nothing is monitored
            }
            let true_peak = shared.profile.lock().peak_meter == 1;
            for s in &m.sources {
                levels.insert(
                    s.name.clone(),
                    if true_peak {
                        s.levels.true_peak_db.clone()
                    } else {
                        s.levels.peak_db.clone()
                    },
                );
            }
        }
        *shared.levels.lock() = levels;
    }
}

/// User + kernel CPU time of this process in 100 ns units.
pub fn process_cpu_time_100ns() -> u64 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let (mut a, mut b, mut k, mut u) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe {
        if GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u).is_err() {
            return 0;
        }
    }
    let f = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
    f(k) + f(u)
}

/// Working set of this process in bytes (what Task Manager shows as memory).
pub fn process_memory_bytes() -> u64 {
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut pmc = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    unsafe {
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb).as_bool() {
            pmc.WorkingSetSize as u64
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsr_core::Source;

    /// Whole-engine smoke test: graphics + audio threads with a colour, text and
    /// filtered source, a transition, studio mode and a recording through ffmpeg.
    #[test]
    fn engine_runs_scene_and_records() {
        if crate::d3d::Device::new().is_err() && std::env::var_os("OBSR_REQUIRE_D3D").is_none() {
            return;
        }
        let mut c = SceneCollection::new_default("test");
        let mut color = Source::new("color_source_v3", "bg");
        color
            .settings
            .insert("color".into(), (0xFF3060C0u32 as i64).into());
        color.settings.insert("width".into(), 320.into());
        color.settings.insert("height".into(), 180.into());
        let mut text = Source::new("text_gdiplus_v3", "label");
        text.settings.insert("text".into(), "テスト".into());
        text.settings.insert(
            "font".into(),
            serde_json::json!({"face": "Arial", "size": 48, "flags": 1}),
        );
        text.filters.push(obsr_core::source::Filter {
            id: "color_filter_v2".into(),
            name: "cc".into(),
            enabled: true,
            settings: serde_json::json!({"saturation": -1.0})
                .as_object()
                .unwrap()
                .clone(),
        });
        c.sources.push(color);
        c.sources.push(text);
        c.scene_mut("Scene").unwrap().add("bg");
        c.scene_mut("Scene").unwrap().add("label");
        c.add_scene("Two");
        c.scene_mut("Two").unwrap().add("bg");
        let p = Profile {
            base_width: 320,
            base_height: 180,
            output_width: 320,
            output_height: 180,
            fps_num: 30,
            rec_path: std::env::temp_dir()
                .join(format!("obsr-eng-{}", std::process::id()))
                .display()
                .to_string(),
            stream_encoder: "x264".into(),
            rec_encoder: "x264".into(),
            color_space: "709".into(),
            color_format: "NV12".into(),
            ..Default::default()
        };
        let rec_dir = PathBuf::from(&p.rec_path);
        let engine = Engine::start(c, p);
        // first frames can take a while on a cold runner (font enumeration, shader compile)
        let t0 = std::time::Instant::now();
        while engine.shared.preview.lock().serial == 0 && t0.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(
            engine.shared.stats.lock().last_error.is_none(),
            "{:?}",
            engine.shared.stats.lock().last_error
        );
        let pf = engine.shared.preview.lock().clone();
        assert!(
            pf.serial > 0 && pf.width == 320,
            "preview {} {}",
            pf.serial,
            pf.width
        );
        // colour source is drawn at (0,0)
        let px = &pf.rgba[(10 * 320 + 300) * 4..(10 * 320 + 300) * 4 + 4];
        // 0xFF3060C0 is ABGR: R=0xC0 G=0x60 B=0x30
        assert!(px[0] > 180 && px[2] < 70, "bg pixel {px:?}");
        // the text input must have been created and drawn (white glyphs top-left)
        let white = (0..60usize)
            .flat_map(|y| (0..200usize).map(move |x| (y, x)))
            .filter(|&(y, x)| {
                let i = (y * 320 + x) * 4;
                pf.rgba[i] > 200 && pf.rgba[i + 1] > 200 && pf.rgba[i + 2] > 200
            })
            .count();
        assert!(white > 50, "text not drawn ({white} white pixels)");
        // studio mode + transition
        engine.shared.studio_mode.store(true, Ordering::Relaxed);
        engine.transition_to("Two");
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(engine.shared.studio_preview.lock().serial > 0);
        let has_ffmpeg = std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_ok();
        if has_ffmpeg {
            engine
                .start_output(OutputKind::Recording)
                .expect("recording starts");
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let path = engine.stop_output(OutputKind::Recording).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2500));
            let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            assert!(len > 1000, "recording size {len}");
        }
        drop(engine);
        let _ = std::fs::remove_dir_all(rec_dir);
    }
}

/// obs-websocket backend over the engine.
pub struct WebSocketBackend {
    pub engine: Arc<Engine>,
    cpu: Mutex<(u64, u64, f64)>,
}

impl WebSocketBackend {
    pub fn new(engine: Arc<Engine>) -> Self {
        Self {
            engine,
            cpu: Mutex::new((now_ns(), process_cpu_time_100ns(), 0.0)),
        }
    }
}

fn ws_kind(o: obsr_core::websocket::Output) -> Option<OutputKind> {
    use obsr_core::websocket::Output as O;
    match o {
        O::Record => Some(OutputKind::Recording),
        O::Stream => Some(OutputKind::Streaming),
        O::ReplayBuffer => Some(OutputKind::ReplayBuffer),
        O::VirtualCam => None,
    }
}

impl obsr_core::websocket::ObsBackend for WebSocketBackend {
    fn collection(&self) -> &Mutex<SceneCollection> {
        &self.engine.shared.collection
    }
    fn output_active(&self, o: obsr_core::websocket::Output) -> bool {
        ws_kind(o)
            .map(|k| self.engine.is_active(k))
            .unwrap_or_else(|| self.engine.virtualcam_active())
    }
    fn output_start(&self, o: obsr_core::websocket::Output) -> Result<(), String> {
        match ws_kind(o) {
            Some(k) => self.engine.start_output(k),
            None => self.engine.start_virtualcam(),
        }
    }
    fn output_stop(&self, o: obsr_core::websocket::Output) -> Result<(), String> {
        match ws_kind(o) {
            Some(k) => {
                self.engine.stop_output(k);
                Ok(())
            }
            None => {
                self.engine.stop_virtualcam();
                Ok(())
            }
        }
    }
    fn output_duration_ns(&self, o: obsr_core::websocket::Output) -> u64 {
        let st = self.engine.shared.stats.lock();
        let since = match ws_kind(o) {
            Some(OutputKind::Recording) => st.recording_since,
            Some(OutputKind::Streaming) => st.streaming_since,
            Some(OutputKind::ReplayBuffer) => st.replay_since,
            None => None,
        };
        since.map(|s| now_ns().saturating_sub(s)).unwrap_or(0)
    }
    fn output_bytes(&self, o: obsr_core::websocket::Output) -> u64 {
        ws_kind(o).map(|k| self.engine.output_bytes(k)).unwrap_or(0)
    }
    fn save_replay(&self) -> Result<(), String> {
        self.engine.save_replay()
    }
    fn last_recording(&self) -> Option<String> {
        self.engine
            .shared
            .last_output_path
            .lock()
            .as_ref()
            .map(|p| p.display().to_string())
    }
    fn set_program_scene(&self, name: &str) {
        self.engine.transition_to(name);
    }
    fn studio_mode(&self) -> bool {
        self.engine.shared.studio_mode.load(Ordering::Relaxed)
    }
    fn set_studio_mode(&self, on: bool) {
        let was = self.engine.shared.studio_mode.swap(on, Ordering::Relaxed);
        if was && !on {
            let mut c = self.engine.shared.collection.lock();
            c.current_scene = c.current_program_scene.clone();
        }
    }
    fn video(&self) -> (u32, u32, u32, u32, u32, u32) {
        let p = self.engine.shared.profile.lock();
        (
            p.base_width,
            p.base_height,
            p.output_width,
            p.output_height,
            p.fps_num,
            p.fps_den,
        )
    }
    fn stats(&self) -> (f64, f64, f64, f64, u64, u64) {
        let cpu = {
            let mut c = self.cpu.lock();
            let (t, b) = (now_ns(), process_cpu_time_100ns());
            if t - c.0 > 500_000_000 {
                let cores = std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(1) as f64;
                c.2 = (b - c.1) as f64 * 100.0 / ((t - c.0) as f64 / 100.0) / cores * 100.0 / 100.0;
                *c = (t, b, c.2);
            }
            c.2
        };
        let st = self.engine.shared.stats.lock();
        (
            st.fps,
            st.render_ms,
            cpu,
            process_memory_bytes() as f64 / 1048576.0,
            st.skipped_frames,
            st.total_frames,
        )
    }
    fn profile_name(&self) -> String {
        String::new()
    }
    fn media_action(&self, input: &str, action: &str) {
        self.engine.media_control(input, action);
    }
    fn mark_dirty(&self) {
        self.engine.shared.dirty.store(true, Ordering::Relaxed);
    }
    fn record_paused(&self) -> bool {
        self.engine.recording_paused()
    }
    fn set_record_paused(&self, pause: bool) {
        self.engine.set_recording_paused(pause);
    }
}

/// Advanced → プロセスの優先度 (OBS' SetProcessPriority).
pub fn set_process_priority(name: &str) {
    use windows::Win32::System::Threading::*;
    let class = match name {
        "High" => HIGH_PRIORITY_CLASS,
        "AboveNormal" => ABOVE_NORMAL_PRIORITY_CLASS,
        "BelowNormal" => BELOW_NORMAL_PRIORITY_CLASS,
        "Idle" => IDLE_PRIORITY_CLASS,
        _ => NORMAL_PRIORITY_CLASS,
    };
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), class);
    }
}
