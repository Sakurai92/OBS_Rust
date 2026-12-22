//! The running "obs" instance: graphics thread, audio thread and outputs.
//! Port (by behaviour) of libobs/obs-video.c obs_graphics_thread,
//! obs-audio.c audio thread wiring, and the frontend's output handling
//! (frontend/utility/BasicOutputHandler.cpp, simplified).

use crate::capture::{self, CaptureTarget, WgcCapture};
use crate::capture_legacy::{AnyCapture, DxgiCapture, GdiCapture};
use crate::clock::{now_ns, sleep_until_ns};
use crate::compositor::{Compositor, DrawItem, DrawSource};
use crate::d3d::Device;
use crate::ffmpeg_out::{find_ffmpeg, FfmpegOutput, OutputConfig, Target, VideoEncoder};
use crate::game_capture::GameCapture;
use crate::wasapi::{Resampler, WasapiCapture};
use obsr_core::audio::{mul_to_db, AudioMixer, SourceAudio};
use obsr_core::math::Affine2;
use obsr_core::profile::Profile;
use obsr_core::scene::{BlendType, Crop, ScaleFilter};
use obsr_core::source::SourceKind;
use obsr_core::video_io::{VideoOutput, VideoOutputInfo};
use obsr_core::SceneCollection;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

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
    pub streaming_since: Option<u64>,
    pub replay_since: Option<u64>,
    pub recording_paused: bool,
    /// Stream reconnect pending: (attempt, retry at ns). Driven by the frontend.
    pub reconnect: Option<(u32, u64)>,
    /// when the stream first started (kept across reconnects)
    pub stream_began: Option<u64>,
    /// Bytes allocated by the core for frames/audio (for the memory display).
    pub core_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OutputKind {
    Recording,
    Streaming,
    ReplayBuffer,
}

impl OutputKind {
    pub const ALL: [Self; 3] = [Self::Recording, Self::Streaming, Self::ReplayBuffer];
}

struct ActiveOutput {
    out: Arc<FfmpegOutput>,
    video_input: u64,
    path: Option<PathBuf>,
}

struct Transition {
    from: String,
    to: String,
    start: u64,
    duration: u64,
    kind: obsr_core::transition::TransitionKind,
    /// unique per transition (the stinger moves `start` to its first frame)
    id: u64,
    /// stinger transition point 0..1
    point: f32,
}

/// A frame rendered by a script-defined source (obs_register_source), BGRA.
#[derive(Default, Clone)]
pub struct ScriptFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub serial: u64,
}

/// Virtual camera output type (OBS 30 vcam config): None = program,
/// Some("\u{1}preview") = preview scene, Some(name) = that scene / source.
/// Graphics start-up failure, shown once by the frontend.
pub static GFX_ERROR: Mutex<Option<String>> = Mutex::new(None);

pub static VCAM_SOURCE: Mutex<Option<String>> = Mutex::new(None);

pub struct Shared {
    /// outputs that stopped by themselves: kind, stop code, error text
    pub stopped: Mutex<Vec<(OutputKind, obsr_core::StopCode, String)>>,
    /// status bar messages: locale key and argument
    pub status_msgs: Arc<Mutex<Vec<(&'static str, String)>>>,
    /// script-defined sources: name -> latest frame (filled by the frontend)
    pub script_frames: Mutex<HashMap<String, ScriptFrame>>,
    pub collection: Mutex<SceneCollection>,
    pub profile: Mutex<Profile>,
    pub preview: Mutex<PreviewFrame>,
    /// Per audio source: peak dB per channel.
    pub levels: Mutex<HashMap<String, Vec<f32>>>,
    /// what the mixer dock draws (kept while muted, unlike `levels`)
    pub meters: Mutex<HashMap<String, obsr_core::audio::Levels>>,
    pub stats: Mutex<EngineStats>,
    pub encoder: Mutex<VideoEncoder>,
    stop: AtomicBool,
    video: Mutex<Option<Arc<VideoOutput>>>,
    outputs: Mutex<HashMap<OutputKind, ActiveOutput>>,
    /// virtual camera (video input id, queue)
    virtualcam: Mutex<Option<(u64, Arc<crate::virtualcam::VirtualCam>)>>,
    mixer: Mutex<Option<AudioMixer>>,
    transition: Mutex<Option<Transition>>,
    /// Frontend hotkey presses for the UI thread ("OBSBasic.StartRecording",
    /// "OBSBasic.SelectScene:<scene>", ...). Drained by the app each frame.
    pub hotkey_events: Mutex<Vec<String>>,
    /// Studio mode on: the graphics thread also renders `current_scene`.
    pub studio_mode: AtomicBool,
    /// profile changed by a remote request (websocket); the frontend saves it
    pub profile_dirty: AtomicBool,
    pub last_replay: Mutex<Option<PathBuf>>,
    /// T-bar position while dragging (studio mode manual transition)
    pub tbar: Mutex<Option<f32>>,
    pub studio_preview: Mutex<PreviewFrame>,
    /// Multiview open: the graphics thread renders scene thumbnails
    /// (round-robin, one scene per preview tick) into `multiview`.
    pub multiview_on: AtomicBool,
    pub multiview: Mutex<HashMap<String, PreviewFrame>>,
    /// Running browser sources' frames (for the interact window).
    pub browser_frames: Mutex<HashMap<String, Arc<Mutex<crate::browser::BrowserFrame>>>>,
    /// Input for browser sources from the interact window (source, command).
    pub browser_input: Mutex<Vec<(String, crate::browser::Cmd)>>,
    /// reroute_audio browser sources: source -> WebView2 browser process id.
    pub browser_pids: Mutex<HashMap<String, u32>>,
    /// media source controls (in-process decoded files), by source name
    pub media: Mutex<HashMap<String, Arc<crate::mf_media::MediaCtl>>>,
    /// renderer device, for texture encoders
    pub gpu_device: Mutex<Option<crate::native_out::Gpu<Device>>>,
    /// active texture-encoding outputs (fed by the graphics thread)
    pub gpu_feeds: Mutex<Vec<Arc<crate::native_out::GpuFeed>>>,
    /// profiles / collections as the frontend sees them (obs_frontend_get_*)
    pub frontend: Mutex<FrontendInfo>,
    /// frontend actions requested by obs-websocket, run by the app each frame
    pub frontend_cmds: Mutex<Vec<FrontendCmd>>,
    /// BroadcastCustomEvent: (last seq, recent (seq, eventData))
    pub ws_custom: Mutex<(u64, Vec<(u64, serde_json::Value)>)>,
    /// one-shot source renders (GetSourceScreenshot)
    pub shot_reqs: Mutex<Vec<ShotReq>>,
    /// sources shown in source projectors, refreshed per preview tick
    pub source_views: Mutex<HashMap<String, PreviewFrame>>,
    /// key combos injected by TriggerHotkeyByKeySequence
    pub injected_keys: Mutex<Vec<obsr_core::hotkey::KeyCombo>>,
    /// obs_output settings set via SetOutputSettings, by output name
    pub output_settings: Mutex<HashMap<String, serde_json::Map<String, serde_json::Value>>>,
    /// current base size of each video source (obs_source_get_width/height)
    pub source_sizes: Mutex<HashMap<String, (u32, u32)>>,
    /// Script-registered frontend hotkeys (obs_hotkey_register_frontend) → bindings.
    pub script_hotkeys: Mutex<HashMap<String, Vec<obsr_core::hotkey::KeyCombo>>>,
    /// Script hotkey ids pressed since the last poll.
    pub script_hotkey_hits: Mutex<Vec<String>>,
    /// hybrid MP4 chapter markers: (recording start ns, [(offset ns, name)])
    pub chapters: Mutex<(u64, Vec<(u64, String)>)>,
}

#[derive(Clone, Debug, Default)]
pub struct FrontendInfo {
    pub profiles: Vec<String>,
    pub current_profile: String,
    pub collections: Vec<String>,
    pub current_collection: String,
    pub profile_dir: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FrontendCmd {
    SetProfile(String),
    CreateProfile(String),
    RemoveProfile(String),
    SetCollection(String),
    CreateCollection(String),
    OpenProperties(String),
    OpenFilters(String),
    OpenInteract(String),
    OpenSourceProjector(String),
    /// OBS_WEBSOCKET_VIDEO_MIX_TYPE_*: 0 preview, 1 program, 2 multiview
    OpenVideoMixProjector(u8),
}

/// A rendered source: (source w, source h, image w, image h, rgba).
pub type Shot = (u32, u32, u32, u32, Vec<u8>);

pub struct ShotReq {
    pub source: String,
    pub tx: std::sync::mpsc::Sender<Option<Shot>>,
}

pub struct Engine {
    handle: EngineHandle,
    threads: Vec<JoinHandle<()>>,
}

/// Cloneable control handle (used by the UI and obs-websocket).
impl Shared {
    /// Control block for a media source; a fresh one while no reader uses it.
    pub fn media_ctl(&self, name: &str) -> Arc<crate::mf_media::MediaCtl> {
        let mut m = self.media.lock();
        match m.get(name) {
            Some(c) if Arc::strong_count(c) > 1 => c.clone(),
            _ => {
                let c = crate::mf_media::MediaCtl::new();
                m.insert(name.to_string(), c.clone());
                c
            }
        }
    }
    /// Control block of a running media source.
    pub fn media(&self, name: &str) -> Option<Arc<crate::mf_media::MediaCtl>> {
        self.media
            .lock()
            .get(name)
            .filter(|c| Arc::strong_count(c) > 1)
            .cloned()
    }
}

#[derive(Clone)]
pub struct EngineHandle {
    pub shared: Arc<Shared>,
}

impl std::ops::Deref for Engine {
    type Target = EngineHandle;
    fn deref(&self) -> &EngineHandle {
        &self.handle
    }
}

impl Engine {
    pub fn start(collection: SceneCollection, profile: Profile) -> Self {
        obsr_core::audio_filters::set_external_factory(crate::vst::factory);
        let encoder = VideoEncoder::from_obs_id(&profile.stream_encoder);
        let shared = Arc::new(Shared {
            stopped: Default::default(),
            status_msgs: Default::default(),
            collection: Mutex::new(collection),
            profile: Mutex::new(profile),
            preview: Mutex::new(PreviewFrame::default()),
            script_frames: Mutex::new(HashMap::new()),
            levels: Mutex::new(HashMap::new()),
            meters: Mutex::new(HashMap::new()),
            stats: Mutex::new(EngineStats::default()),
            encoder: Mutex::new(encoder),
            stop: AtomicBool::new(false),
            video: Mutex::new(None),
            outputs: Mutex::new(HashMap::new()),
            virtualcam: Mutex::new(None),
            mixer: Mutex::new(None),
            transition: Mutex::new(None),
            hotkey_events: Mutex::new(Vec::new()),
            studio_mode: AtomicBool::new(false),
            profile_dirty: AtomicBool::new(false),
            last_replay: Mutex::new(None),
            tbar: Mutex::new(None),
            studio_preview: Mutex::new(PreviewFrame::default()),
            multiview_on: AtomicBool::new(false),
            multiview: Mutex::new(HashMap::new()),
            browser_frames: Mutex::new(HashMap::new()),
            browser_input: Mutex::new(Vec::new()),
            browser_pids: Mutex::new(HashMap::new()),
            media: Mutex::new(HashMap::new()),
            gpu_device: Mutex::new(None),
            gpu_feeds: Mutex::new(Vec::new()),
            frontend: Mutex::new(FrontendInfo::default()),
            frontend_cmds: Mutex::new(Vec::new()),
            ws_custom: Mutex::new((0, Vec::new())),
            shot_reqs: Mutex::new(Vec::new()),
            source_views: Mutex::new(HashMap::new()),
            injected_keys: Mutex::new(Vec::new()),
            output_settings: Mutex::new(HashMap::new()),
            chapters: Mutex::new((0, Vec::new())),
            source_sizes: Mutex::new(HashMap::new()),
            script_hotkeys: Mutex::new(HashMap::new()),
            script_hotkey_hits: Mutex::new(Vec::new()),
        });
        let s1 = shared.clone();
        let s2 = shared.clone();
        let s3 = shared.clone();
        let threads = vec![
            std::thread::Builder::new()
                .name("libobs: graphics thread".into())
                .spawn(move || {
                    if let Err(e) = graphics_thread(&s1) {
                        log::error!("graphics thread: {e}");
                        log::error!("graphics: {e}");
                        *GFX_ERROR.lock() = Some(e.to_string());
                    }
                })
                .unwrap(),
            std::thread::Builder::new()
                .name("audio-io: audio thread".into())
                .spawn(move || audio_thread(&s2))
                .unwrap(),
            std::thread::Builder::new()
                .name("obs-hotkey-thread".into())
                .spawn(move || hotkey_thread(&s3))
                .unwrap(),
        ];
        Self {
            handle: EngineHandle { shared },
            threads,
        }
    }

    pub fn handle(&self) -> EngineHandle {
        self.handle.clone()
    }
}

impl EngineHandle {
    pub fn is_active(&self, kind: OutputKind) -> bool {
        self.shared.outputs.lock().contains_key(&kind)
    }

    /// Start recording or streaming.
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
        // Enhanced Broadcasting: ask the service for the track layout first
        let mt = if kind == OutputKind::Streaming {
            let m = crate::multitrack::prepare(&p)?;
            // MultitrackVideoOutput: dump the stream to the recording folder
            *crate::native_out::DUMP.lock() = (m.is_some() && p.multitrack.dump).then(|| {
                let dir = if p.rec_path.is_empty() { default_video_dir() } else { PathBuf::from(&p.rec_path) };
                let _ = std::fs::create_dir_all(&dir);
                dir.join(format!("{}.flv", obsr_core::profile::format_filename(
                    "%CCYY-%MM-%DD %hh-%mm-%ss",
                    local_datetime(),
                    true,
                    0.0,
                    (p.base_width, p.base_height),
                    (p.output_width, p.output_height),
                )))
            });
            m
        } else {
            None
        };
        let (target, path) = match kind {
            OutputKind::Recording => {
                let dir = if p.rec_path.is_empty() {
                    default_video_dir()
                } else {
                    PathBuf::from(&p.rec_path)
                };
                std::fs::create_dir_all(&dir)
                    .map_err(|e| format!("録画フォルダを作れません: {e}"))?;
                let custom = p.output_mode == "Advanced" && p.ff.enabled;
                if custom && !p.ff.to_file {
                    // custom output to a URL
                    if p.ff.url.is_empty() {
                        return Err("カスタム出力の URL が設定されていません".into());
                    }
                    (Target::File { path: PathBuf::from(&p.ff.url), format: "custom".into() }, None)
                } else {
                    let dir = if custom && !p.ff.path.is_empty() { PathBuf::from(&p.ff.path) } else { dir };
                    let ext = if custom {
                        p.ff.extension.clone()
                    } else {
                        OutputConfig::file_extension(&p.rec_format).to_string()
                    };
                    let path = output_path(&p, &dir, "", "", &ext);
                    *crate::ffmpeg_out::MUXER_CUSTOM.lock() = p.mux_custom.clone();
                    (
                        Target::File {
                            path: path.clone(),
                            format: p.rec_format.clone(),
                        },
                        Some(path),
                    )
                }
            }
            OutputKind::Streaming => {
                if p.stream_server.is_empty() {
                    return Err("配信サーバーが設定されていません（設定 → 配信）".into());
                }
                let url = if p.stream_server.starts_with("srt://") || p.stream_key.is_empty() {
                    p.stream_server.clone()
                } else {
                    format!("{}/{}", p.stream_server.trim_end_matches('/'), p.stream_key)
                };
                // rtmp_custom "Use authentication": rtmp://user:pass@host/app
                let url = if p.stream_service_type == "rtmp_custom"
                    && p.stream_use_auth
                    && !p.stream_username.is_empty()
                    && url.starts_with("rtmp")
                {
                    match url.split_once("://") {
                        Some((sch, rest)) => format!("{sch}://{}:{}@{rest}", p.stream_username, p.stream_password),
                        None => url,
                    }
                } else {
                    url
                };
                let url = match &mt {
                    Some(m) => m.url.clone(),
                    None => url,
                };
                if mt.is_some() {
                    (Target::Stream { url }, None)
                } else if p.stream_service_type == "whip_custom" {
                    (
                        Target::Whip {
                            url: p.stream_server.clone(),
                            token: p.stream_key.clone(),
                        },
                        None,
                    )
                } else if p.delay_enable && p.delay_sec > 0 {
                    *crate::ffmpeg_out::DELAY_PRESERVE.lock() = (p.delay_preserve && p.reconnect)
                        .then_some((p.retry_delay, p.max_retries));
                    (
                        Target::DelayedStream {
                            url,
                            delay_sec: p.delay_sec,
                        },
                        None,
                    )
                } else {
                    (Target::Stream { url }, None)
                }
            }
            OutputKind::ReplayBuffer => (
                Target::Replay {
                    seconds: p.replay_buffer_seconds.max(1),
                    max_mb: p.replay_buffer_mb.max(1),
                },
                None,
            ),
        };
        // advanced output: per-encoder settings (streamEncoder.json /
        // recordEncoder.json; recording uses the stream encoder when
        // RecEncoder is "none")
        let tuning = if p.output_mode == "Advanced" {
            Some(match kind {
                OutputKind::Recording | OutputKind::ReplayBuffer
                    if p.rec_encoder != "none" && !p.rec_encoder.is_empty() =>
                {
                    p.rec_tuning.clone()
                }
                _ => p.stream_tuning.clone(),
            })
        } else {
            // SimpleOutput::Update: the preset always applies; x264opts only
            // with "Enable Advanced Encoder Settings" (UseAdvanced)
            let enc = VideoEncoder::from_obs_id(&p.stream_encoder);
            let preset = match enc {
                VideoEncoder::X264 => p.simple_preset_x264.clone(),
                VideoEncoder::QsvH264 => match p.simple_preset_qsv.as_str() {
                    "speed" => "veryfast",
                    "quality" => "veryslow",
                    _ => "medium",
                }
                .to_string(),
                VideoEncoder::AmfH264 => p.simple_preset_amd.clone(),
                _ => p.simple_preset_nvenc.clone(),
            };
            let opts = if enc == VideoEncoder::X264 && p.simple_use_advanced {
                p.simple_x264_opts.trim().to_string()
            } else {
                String::new()
            };
            let default = match enc {
                VideoEncoder::X264 => "veryfast",
                VideoEncoder::QsvH264 => "medium",
                VideoEncoder::AmfH264 => "balanced",
                _ => "p5",
            };
            // the defaults are what the encoders use anyway: keep the native path
            (preset != default || !opts.is_empty()).then(|| obsr_core::profile::EncoderTuning {
                bitrate: p.video_bitrate_kbps,
                preset,
                opts,
                ..Default::default()
            })
        };
        let cfg = OutputConfig {
            ffmpeg: find_ffmpeg(),
            target,
            width: p.output_width,
            height: p.output_height,
            fps_num: p.fps_num,
            fps_den: p.fps_den,
            sample_rate: p.sample_rate,
            channels: p.channels,
            // separate recording encoder (Simple: RecQuality != Stream,
            // Advanced: RecEncoder != "none" = use stream encoder)
            encoder: match (kind, p.output_mode.as_str(), p.rec_quality.as_str()) {
                (OutputKind::Recording, "Simple", q) if q != "Stream" && !p.rec_encoder.is_empty() => {
                    VideoEncoder::from_obs_id(&p.rec_encoder)
                }
                (OutputKind::Recording, "Advanced", _) if p.rec_encoder != "none" && !p.rec_encoder.is_empty() => {
                    VideoEncoder::from_obs_id(&p.rec_encoder)
                }
                _ => *self.shared.encoder.lock(),
            },
            video_bitrate_kbps: tuning.as_ref().map(|t| t.bitrate).unwrap_or(p.video_bitrate_kbps),
            audio_bitrate_kbps: mt.as_ref().and_then(|m| m.audio_kbps).unwrap_or(p.audio_bitrate_kbps),
            color: obsr_core::color::VideoColor::from_profile(&p),
            // Simple output recording quality (SimpleOutput::UpdateRecordingSettings)
            quality: match (kind, p.output_mode.as_str(), p.rec_quality.as_str()) {
                (OutputKind::Recording, "Simple", "Small") => Some(23),
                (OutputKind::Recording, "Simple", "HQ") => Some(16),
                (OutputKind::Recording, "Simple", "Lossless") => Some(0),
                _ => tuning.as_ref().filter(|t| t.constant_quality()).map(|t| t.cq),
            },
            tuning: tuning.clone(),
            rescale: match (p.output_mode.as_str(), kind) {
                ("Advanced", OutputKind::Streaming) => p.stream_rescale,
                ("Advanced", _) if p.rec_encoder != "none" && !p.rec_encoder.is_empty() => p.rec_rescale,
                ("Advanced", _) => p.stream_rescale,
                _ => None,
            }
            .filter(|&(w, h)| w >= 2 && h >= 2 && (w, h) != (p.output_width, p.output_height)),
            custom: (kind == OutputKind::Recording && p.output_mode == "Advanced" && p.ff.enabled)
                .then(|| p.ff.clone()),
            multitrack: mt.as_ref().map(|m| m.tracks.clone()).unwrap_or_default(),
            audio_tracks: if p.output_mode == "Advanced" {
                match kind {
                    OutputKind::Streaming => {
                        let t = (p.stream_track.clamp(1, 6) - 1) as usize;
                        vec![(t, p.track_bitrates[t])]
                    }
                    _ => {
                        let v: Vec<(usize, u32)> = (0..6)
                            .filter(|i| p.rec_tracks & (1 << i) != 0)
                            .map(|i| {
                                // custom ffmpeg output: its own audio bitrate
                                let br = if kind == OutputKind::Recording && p.ff.enabled {
                                    p.ff.abitrate
                                } else {
                                    p.track_bitrates[i]
                                };
                                (i, br)
                            })
                            .collect();
                        if v.is_empty() { vec![(0, p.track_bitrates[0])] } else { v }
                    }
                }
            } else {
                Vec::new()
            },
        };
        cfg.validate()?;
        if !cfg.multitrack.is_empty() && !crate::native_out::eligible(&cfg) {
            return Err("マルチトラックビデオにはハードウェア H.264 エンコーダー (NVENC / QSV / AMF) が必要です".into());
        }
        let gpu = self.shared.gpu_device.lock().as_ref().map(|d| d.0.clone());
        let out = FfmpegOutput::start_with(&cfg, gpu.as_ref()).map_err(|e| e.to_string())?;
        if let Some(m) = self.shared.mixer.lock().as_mut() {
            m.set_track_active(0, true);
        }
        let o2 = out.clone();
        // texture encoding takes frames from the renderer instead
        let video_input = match &out.gpu_feed {
            Some(f) => {
                self.shared.gpu_feeds.lock().push(f.clone());
                u64::MAX
            }
            None => video.connect(1, Box::new(move |f| o2.write_video(&f.data))),
        };
        self.shared.outputs.lock().insert(
            kind,
            ActiveOutput {
                out,
                video_input,
                path,
            },
        );
        let mut st = self.shared.stats.lock();
        match kind {
            OutputKind::Recording => {
                st.recording_since = Some(now_ns());
                *self.shared.chapters.lock() = (now_ns(), Vec::new());
            }
            OutputKind::Streaming => {
                st.streaming_since = Some(now_ns());
                if st.reconnect.is_none() {
                    st.stream_began = st.streaming_since;
                }
            }
            OutputKind::ReplayBuffer => st.replay_since = Some(now_ns()),
        }
        Ok(())
    }

    /// (bytes sent/written, frames dropped by the encoder, frames fed)
    pub fn output_stats(&self, kind: OutputKind) -> Option<(u64, u64, u64)> {
        use std::sync::atomic::Ordering::Relaxed;
        self.shared.outputs.lock().get(&kind).map(|o| {
            (
                o.out
                    .rtmp
                    .as_ref()
                    .map(|r| r.bytes_sent.load(Relaxed))
                    .unwrap_or_else(|| o.out.progress.total_size.load(Relaxed)),
                o.out.progress.drop_frames.load(Relaxed)
                    + o.out
                        .rtmp
                        .as_ref()
                        .map(|r| r.dropped_frames.load(Relaxed))
                        .unwrap_or(0),
                o.out.frames(),
            )
        })
    }

    /// The stream reached the server (OBS' "start" / "reconnect_success").
    pub fn output_connected(&self, kind: OutputKind) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        self.shared.outputs.lock().get(&kind).is_some_and(|o| match &o.out.rtmp {
            Some(r) => r.connected.load(Relaxed),
            None => o.out.progress.total_size.load(Relaxed) > 0,
        })
    }

    /// obs_output_get_congestion of the stream, 0..1
    pub fn output_congestion(&self) -> f32 {
        let o = self.shared.outputs.lock();
        let r = o.get(&OutputKind::Streaming).and_then(|o| o.out.rtmp.clone());
        r.map(|r| r.congestion.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0).unwrap_or(0.0)
    }

    pub fn stream_failed(&self, code: obsr_core::StopCode, err: String) {
        stream_failed(&self.shared, code, err)
    }

    /// Start the virtual camera (OBSBasic::StartVirtualCam).
    pub fn start_virtualcam(&self) -> Result<(), String> {
        if self.shared.virtualcam.lock().is_some() {
            return Ok(());
        }
        let video = self
            .shared
            .video
            .lock()
            .clone()
            .ok_or("video not running")?;
        let info = video.info().clone();
        let interval = info.frame_time_ns() / 100;
        let vc = Arc::new(crate::virtualcam::VirtualCam::start(
            info.width,
            info.height,
            interval,
        )?);
        let v2 = vc.clone();
        let id = video.connect(
            1,
            Box::new(move |f| {
                if VCAM_SOURCE.lock().is_some() {
                    return; // fed by the render thread instead
                }
                if info.format == obsr_core::VideoFormat::Nv12 {
                    v2.write(&f.data, &f.linesize, f.timestamp)
                } else {
                    // virtual camera takes NV12 (libobs converts with video_scaler)
                    let p =
                        obsr_core::color::to_nv12(info.format, info.width, info.height, &f.data);
                    let ls = [info.width, info.width.div_ceil(2) * 2];
                    v2.write(&p, &ls, f.timestamp)
                }
            }),
        );
        *self.shared.virtualcam.lock() = Some((id, vc));
        Ok(())
    }

    pub fn stop_virtualcam(&self) {
        if let Some((id, _vc)) = self.shared.virtualcam.lock().take() {
            if let Some(v) = self.shared.video.lock().as_ref() {
                v.disconnect(id);
            }
        }
    }

    pub fn virtualcam_active(&self) -> bool {
        self.shared.virtualcam.lock().is_some()
    }

    /// Stop an output; returns the recording path if any. Finalizing runs in the background.
    pub fn stop_output(&self, kind: OutputKind) -> Option<PathBuf> {
        stop_output(&self.shared, kind)
    }

    /// Pause / resume recording (OBSBasic::PauseRecording).
    pub fn set_recording_paused(&self, paused: bool) {
        if let Some(o) = self.shared.outputs.lock().get(&OutputKind::Recording) {
            o.out.set_paused(paused);
            self.shared.stats.lock().recording_paused = paused;
        }
    }

    /// Split the recording into a new file (obs_output "split_file").
    pub fn split_recording(&self) -> Result<Option<PathBuf>, String> {
        if !self.is_active(OutputKind::Recording) {
            return Ok(None);
        }
        let old = self.stop_output(OutputKind::Recording);
        self.start_output(OutputKind::Recording)?;
        Ok(old)
    }

    /// Save the replay buffer (OBSBasic.SaveReplayBuffer) in the background; returns the file path.
    pub fn save_replay(&self) -> Result<PathBuf, String> {
        if !self.is_active(OutputKind::ReplayBuffer) {
            return Err("リプレイバッファが開始されていません".into());
        }
        let p = self.shared.profile.lock().clone();
        let dir = if p.rec_path.is_empty() {
            default_video_dir()
        } else {
            PathBuf::from(&p.rec_path)
        };
        let fmt = p.rec_format.clone();
        let ext = OutputConfig::file_extension(&fmt);
        let out = output_path(&p, &dir, &p.replay_prefix, &p.replay_suffix, ext);
        let flv = self
            .shared
            .outputs
            .lock()
            .get(&OutputKind::ReplayBuffer)
            .and_then(|o| o.out.replay.clone())
            .and_then(|r| r.lock().snapshot())
            .ok_or("リプレイバッファにまだデータがありません")?;
        let o2 = out.clone();
        *self.shared.last_replay.lock() = Some(out.clone());
        let sh = self.shared.clone();
        std::thread::spawn(move || {
            match crate::ffmpeg_out::save_flv(&find_ffmpeg(), &flv, &o2, &fmt) {
                Ok(()) => sh
                    .status_msgs
                    .lock()
                    .push(("Basic.StatusBar.ReplayBufferSavedTo", o2.display().to_string())),
                Err(e) => sh.stopped.lock().push((OutputKind::ReplayBuffer, obsr_core::StopCode::Error, e)),
            }
        });
        Ok(out)
    }

    /// Scene switch with the current transition (port of TransitionToScene).
    /// Move the T-bar (OBSBasic::TBarChanged): starts a manual transition to
    /// the preview scene; `pos` 0..1.
    pub fn set_tbar(&self, pos: f32) {
        let pos = pos.clamp(0.0, 1.0);
        if self.shared.tbar.lock().is_none() {
            let preview = self.shared.collection.lock().current_scene.clone();
            if preview == self.shared.collection.lock().current_program_scene {
                return;
            }
            self.transition_to(&preview);
        }
        *self.shared.tbar.lock() = Some(pos);
    }

    /// Release the T-bar (OBSBasic::TBarReleased): completes when at the end,
    /// otherwise cancels back to the old program scene.
    pub fn release_tbar(&self) {
        let Some(pos) = self.shared.tbar.lock().take() else {
            return;
        };
        // lock order everywhere: collection, then transition
        let mut c = self.shared.collection.lock();
        if let Some(t) = self.shared.transition.lock().take().filter(|_| pos < 0.999) {
            c.current_program_scene = t.from;
        }
    }

    pub fn tbar(&self) -> Option<f32> {
        *self.shared.tbar.lock()
    }

    /// Progress 0..1 of the running transition (None when idle).
    pub fn transition_progress(&self) -> Option<f64> {
        self.shared.transition.lock().as_ref().map(|t| {
            ((now_ns().saturating_sub(t.start)) as f64 / t.duration.max(1) as f64).min(1.0)
        })
    }

    /// One render of a source: (source w, h, image w, h, RGBA) or None.
    pub fn render_source(&self, name: &str) -> std::sync::mpsc::Receiver<Option<(u32, u32, u32, u32, Vec<u8>)>> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.shared.shot_reqs.lock().push(ShotReq { source: name.to_string(), tx });
        rx
    }

    /// OBSBasic::Screenshot: a PNG of a source (or the program scene) in the
    /// recording folder, "Screenshot %CCYY-%MM-%DD %hh-%mm-%ss.png".
    pub fn save_screenshot(&self, source: Option<String>) -> PathBuf {
        let p = self.shared.profile.lock().clone();
        let dir = if p.rec_path.is_empty() {
            default_video_dir()
        } else {
            PathBuf::from(&p.rec_path)
        };
        let base = obsr_core::profile::format_filename(
            "Screenshot %CCYY-%MM-%DD %hh-%mm-%ss",
            local_datetime(),
            true,
            0.0,
            (p.base_width, p.base_height),
            (p.output_width, p.output_height),
        );
        let mut path = dir.join(format!("{base}.png"));
        let mut n = 2;
        while path.exists() && !p.overwrite_if_exists {
            path = dir.join(format!("{base} ({n}).png"));
            n += 1;
        }
        let name =
            source.unwrap_or_else(|| self.shared.collection.lock().current_program_scene.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        self.shared
            .shot_reqs
            .lock()
            .push(ShotReq { source: name, tx });
        let out = path.clone();
        std::thread::spawn(move || {
            let Ok(Some((sw, sh, w, h, rgba))) = rx.recv_timeout(std::time::Duration::from_secs(5))
            else {
                log::warn!("screenshot: render failed");
                return;
            };
            let (w, h, rgba) = crate::shot::resize_rgba(&rgba, w, h, sw, sh);
            match crate::shot::encode(&rgba, w, h, "png", -1) {
                Ok(b) => {
                    let _ = std::fs::create_dir_all(out.parent().unwrap_or(&out));
                    if let Err(e) = std::fs::write(&out, b) {
                        log::warn!("screenshot: {e}");
                    }
                }
                Err(e) => log::warn!("screenshot: {e}"),
            }
        });
        path
    }

    /// File of the running recording.
    pub fn recording_path(&self) -> Option<PathBuf> {
        self.shared
            .outputs
            .lock()
            .get(&OutputKind::Recording)
            .and_then(|o| o.path.clone())
    }

    /// obs_frontend_recording_add_chapter: only the hybrid MP4 format has chapters.
    pub fn add_chapter(&self, name: Option<String>) -> bool {
        if self.shared.profile.lock().rec_format != "hybrid_mp4" {
            return false;
        }
        let mut c = self.shared.chapters.lock();
        let n = c.1.len() + 1;
        let off = now_ns().saturating_sub(c.0);
        c.1.push((off, name.unwrap_or_else(|| format!("Unnamed {n}"))));
        true
    }

    pub fn transition_to(&self, scene: &str) {
        let mut c = self.shared.collection.lock();
        if c.current_program_scene == scene {
            return;
        }
        let from = std::mem::replace(&mut c.current_program_scene, scene.to_string());
        let list: Vec<_> = c
            .transitions
            .iter()
            .map(|t| (t.id.clone(), t.name.clone(), t.settings.clone()))
            .collect();
        // per-scene override (OBSBasic::GetOverrideTransition): the scene's
        // private settings "transition" / "transition_duration"
        let ov = c
            .source(scene)
            .and_then(|s| s.extra.get("private_settings"))
            .and_then(|p| p.as_object())
            .and_then(|p| {
                let name = p.get("transition")?.as_str()?.to_string();
                let known = name == "Fade" || name == "Cut" || list.iter().any(|t| t.1 == name);
                known.then(|| (name, p.get("transition_duration").and_then(|d| d.as_u64())))
            });
        let (tname, tdur) = match ov {
            Some((n, d)) => (n, d.unwrap_or(300) as u32),
            None => (c.current_transition.clone(), c.transition_duration_ms),
        };
        let kind = obsr_core::transition::TransitionKind::from_name(&tname, &list);
        drop(c);
        // fixed length: the media plus 250 ms (obs_transition_enable_fixed)
        let (dur, point) = match &kind {
            obsr_core::transition::TransitionKind::Stinger(s) => {
                let i = crate::ffmpeg_in::probe(&s.path);
                s.timing(i.duration_ms, i.frames())
            }
            _ => (tdur as u64 * 1_000_000, 0.5),
        };
        *self.shared.transition.lock() = Some(Transition {
            from,
            to: scene.to_string(),
            start: now_ns(),
            duration: dur,
            kind,
            id: now_ns(),
            point,
        });
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        stop_output(&self.shared, OutputKind::Recording);
        stop_output(&self.shared, OutputKind::Streaming);
        stop_output(&self.shared, OutputKind::ReplayBuffer);
        self.shared.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// can_reconnect / output_reconnect: a lost connection (or a failed retry)
/// is tried again after RetryDelay, growing 1.5x up to 15 minutes; anything
/// else is reported.
fn stream_failed(shared: &Shared, code: obsr_core::StopCode, err: String) {
    let p = shared.profile.lock().clone();
    let mut st = shared.stats.lock();
    let tries = st.reconnect.map(|r| r.0).unwrap_or(0);
    let lost = code == obsr_core::StopCode::Disconnected || tries > 0;
    if p.reconnect && lost && tries < p.max_retries {
        let sec = (p.retry_delay as f64 * 1.5f64.powi(tries as i32)).min(900.0);
        st.reconnect = Some((tries + 1, now_ns() + (sec * 1e9) as u64));
        return;
    }
    st.reconnect = None;
    st.stream_began = None;
    drop(st);
    let code = if tries > 0 { obsr_core::StopCode::Disconnected } else { code };
    shared.stopped.lock().push((OutputKind::Streaming, code, err));
}

fn stop_output(shared: &Shared, kind: OutputKind) -> Option<PathBuf> {
    let o = shared.outputs.lock().remove(&kind)?;
    if let Some(v) = shared.video.lock().as_ref() {
        v.disconnect(o.video_input);
    }
    // never take the mixer while holding `outputs`: the audio thread needs both
    let last = shared.outputs.lock().is_empty();
    if last {
        if let Some(m) = shared.mixer.lock().as_mut() {
            m.set_track_active(0, false);
        }
    }
    let mut st = shared.stats.lock();
    match kind {
        OutputKind::Recording => {
            st.recording_since = None;
            st.recording_paused = false;
        }
        OutputKind::Streaming => st.streaming_since = None,
        OutputKind::ReplayBuffer => st.replay_since = None,
    }
    drop(st);
    let out = o.out;
    let chapters = if kind == OutputKind::Recording {
        std::mem::take(&mut shared.chapters.lock().1)
    } else {
        Vec::new()
    };
    let path = o.path.clone();
    let remux = kind == OutputKind::Recording && shared.profile.lock().auto_remux;
    let msgs = shared.status_msgs.clone();
    std::thread::spawn(move || {
        out.stop();
        if let (Some(p), false) = (&path, chapters.is_empty()) {
            if let Err(e) = crate::ffmpeg_out::add_chapters(&find_ffmpeg(), p, &chapters) {
                log::warn!("chapters: {e}");
            }
        }
        if let (Some(p), true) = (&path, remux) {
            match crate::ffmpeg_out::remux_to_mp4(&find_ffmpeg(), p) {
                Ok(_) => msgs.lock().push(("Basic.StatusBar.AutoRemuxedTo", p.with_extension("mp4").display().to_string())),
                Err(e) => log::warn!("auto remux: {e}"),
            }
        }
    });
    o.path
}

pub fn default_video_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(|p| PathBuf::from(p).join("Videos"))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// OBS default filename format "%CCYY-%MM-%DD %hh-%mm-%ss".
pub fn local_datetime() -> obsr_core::profile::DateTime {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    obsr_core::profile::DateTime {
        year: t.wYear as u32,
        month: t.wMonth as u32,
        day: t.wDay as u32,
        hour: t.wHour as u32,
        minute: t.wMinute as u32,
        second: t.wSecond as u32,
        weekday: t.wDayOfWeek as u32,
    }
}

/// File name from the profile's FilenameFormatting; adds " (n)" when the
/// file exists and overwriting is off (OBS: GetOutputFilename / FindBestFilename).
fn output_path(
    p: &obsr_core::profile::Profile,
    dir: &std::path::Path,
    prefix: &str,
    suffix: &str,
    ext: &str,
) -> PathBuf {
    let fps = p.fps_num as f64 / p.fps_den.max(1) as f64;
    let mut base = obsr_core::profile::format_filename(
        &p.filename_format,
        local_datetime(),
        true,
        fps,
        (p.base_width, p.base_height),
        (p.output_width, p.output_height),
    );
    // GetFormatString: one space between prefix / suffix and the name
    if !prefix.is_empty() {
        let sep = if prefix.ends_with(' ') { "" } else { " " };
        base = format!("{prefix}{sep}{base}");
    }
    if !suffix.is_empty() {
        let sep = if suffix.starts_with(' ') { "" } else { " " };
        base = format!("{base}{sep}{suffix}");
    }
    if p.no_space_filename {
        base = base.replace(' ', "_");
    }
    let mut path = dir.join(format!("{base}.{ext}"));
    if !p.overwrite_if_exists {
        let mut n = 2;
        while path.exists() {
            // FindBestFilename: "_N" without spaces, " (N)" otherwise
            path = if p.no_space_filename {
                dir.join(format!("{base}_{n}.{ext}"))
            } else {
                dir.join(format!("{base} ({n}).{ext}"))
            };
            n += 1;
        }
    }
    path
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
    srgb_off: bool,
    opacity: f32,
    color: Option<([f32; 4], u32, u32)>,
    effect: Option<obsr_core::video_filters::VideoEffect>,
    /// per-filter render passes (each into its own texture, like OBS)
    passes: Vec<obsr_core::video_filters::VideoEffect>,
    /// luma wipe (time, softness, invert)
    luma: Option<(f32, f32, bool)>,
    /// deinterlace (mode, bottom field first)
    deint: Option<(u8, bool)>,
    /// transition layer slot (0 = straight onto the canvas)
    layer: u8,
}

/// Color from OBS' 0xAABBGGRR integer.
fn obs_color(v: i64) -> [f32; 4] {
    let v = v as u32;
    [
        (v & 0xff) as f32 / 255.0,
        ((v >> 8) & 0xff) as f32 / 255.0,
        ((v >> 16) & 0xff) as f32 / 255.0,
        ((v >> 24) & 0xff) as f32 / 255.0,
    ]
}

/// Update transforms and flatten a scene, recursing into nested scenes.
/// Base size of a source as the scene sees it (obs_source_get_width/height).
pub fn source_size(
    c: &SceneCollection,
    name: &str,
    sizes: &HashMap<String, (u32, u32)>,
    canvas: (u32, u32),
) -> (u32, u32) {
    let Some(src) = c.source(name) else {
        return (0, 0);
    };
    match src.kind {
        SourceKind::Scene => canvas,
        SourceKind::Group => c.group_size(name).unwrap_or(canvas),
        _ if src.id.starts_with("color_source") => {
            let d = obsr_core::source::color_source_defaults(&src.id);
            (
                src.setting_i64("width").unwrap_or(d.1 as i64).max(0) as u32,
                src.setting_i64("height").unwrap_or(d.2 as i64).max(0) as u32,
            )
        }
        _ => sizes.get(name).copied().unwrap_or((0, 0)),
    }
}

/// Scenes shown in the multiview (private setting show_in_multiview).
/// Size as obs_source_get_width/height report it (scenes: the canvas).
/// Set while the preview stretches an item inside a group.
pub static DEFER_GROUP_RESIZE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn source_size_of(shared: &Shared, name: &str) -> (u32, u32) {
    let canvas = {
        let p = shared.profile.lock();
        (p.base_width, p.base_height)
    };
    let sizes = shared.source_sizes.lock().clone();
    source_size(&shared.collection.lock(), name, &sizes, canvas)
}

pub fn multiview_scenes(c: &SceneCollection) -> Vec<String> {
    c.scene_order
        .iter()
        .filter(|n| {
            c.source(n)
                .and_then(|s| s.extra.get("private_settings"))
                .and_then(|p| p.get("show_in_multiview"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
        })
        .cloned()
        .collect()
}

/// Flatten one source stretched over the whole canvas; returns its own size.
fn flatten_source(
    c: &mut SceneCollection,
    name: &str,
    sizes: &HashMap<String, (u32, u32)>,
    canvas: (u32, u32),
    out: &mut Vec<Flat>,
) -> Option<(u32, u32)> {
    c.source(name)?;
    let size = source_size(c, name, sizes, canvas);
    if size.0 == 0 || size.1 == 0 {
        return None;
    }
    const TMP: &str = "\u{1}obsr-single-source";
    let mut sc = obsr_core::scene::Scene::new(TMP);
    let mut it = obsr_core::scene::SceneItem::new(1, name);
    it.bounds_type = obsr_core::scene::BoundsType::Stretch;
    it.bounds = obsr_core::Vec2::new(canvas.0 as f32, canvas.1 as f32);
    sc.items.push(it);
    c.scenes.push(sc);
    flatten(c, TMP, Affine2::IDENTITY, 1.0, sizes, canvas, 0, out);
    c.scenes.retain(|s| s.name != TMP);
    Some(size)
}

/// Scene item show/hide transitions (obs_sceneitem_set_transition):
/// (scene, item id) -> (last visible, active: (start, showing, ms, kind)).
type ItemAnim = (bool, Option<(std::time::Instant, bool, u64, ItemTrans)>);
static ITEM_VIS: parking_lot::Mutex<Option<HashMap<(String, i64), ItemAnim>>> = parking_lot::Mutex::new(None);

#[derive(Clone, Copy, Debug)]
enum ItemTrans {
    Cut,
    /// also luma wipes and stingers (not drawn per item here)
    Fade,
    Slide((f32, f32)),
    Swipe((f32, f32), bool),
    Color(i64, f32),
}

/// How a show / hide transition draws the item at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Anim {
    draw: bool,
    opacity: f32,
    /// parts of the width / height cut away: left, top, right, bottom
    cut: [f32; 4],
    /// movement in item widths / heights
    shift: (f32, f32),
    /// color drawn over the item, with its strength
    color: Option<(i64, f32)>,
}

impl Anim {
    fn still(draw: bool) -> Self {
        Anim { draw, opacity: 1.0, cut: [0.0; 4], shift: (0.0, 0.0), color: None }
    }

    /// The image moved by `d` and clipped to the item.
    fn moved(d: (f32, f32)) -> Self {
        let cut = [(-d.0).max(0.0), (-d.1).max(0.0), d.0.max(0.0), d.1.max(0.0)];
        Anim { cut, shift: (cut[2], cut[3]), ..Self::still(true) }
    }

    /// The image in place, only the last `v` of it seen from `dir`.
    fn uncovered(dir: (f32, f32), v: f32) -> Self {
        let f = |d: f32| if d > 0.0 { (1.0 - v, 0.0) } else if d < 0.0 { (0.0, 1.0 - v) } else { (0.0, 0.0) };
        let ((l, r), (t, b)) = (f(dir.0), f(dir.1));
        Anim { cut: [l, t, r, b], shift: (l, t), ..Self::still(true) }
    }

    /// The effects of obs-transitions with nothing on the other side.
    fn at(kind: ItemTrans, showing: bool, t: f32) -> Self {
        let mul = |d: (f32, f32), k: f32| (d.0 * k, d.1 * k);
        // cubic_ease_in_out
        let e = if t < 0.5 { 4.0 * t * t * t } else { let u = 2.0 * t - 2.0; (t - 1.0) * u * u + 1.0 };
        match (kind, showing) {
            (ItemTrans::Cut, _) => Self::still(showing),
            (ItemTrans::Fade, _) => Anim { opacity: if showing { t } else { 1.0 - t }, ..Self::still(true) },
            (ItemTrans::Slide(d), true) | (ItemTrans::Swipe(d, true), true) => Self::moved(mul(d, 1.0 - e)),
            (ItemTrans::Slide(d), false) | (ItemTrans::Swipe(d, false), false) => Self::moved(mul(d, -e)),
            (ItemTrans::Swipe(d, false), true) => Self::uncovered(d, e),
            (ItemTrans::Swipe(d, true), false) => Self::uncovered(mul(d, -1.0), 1.0 - e),
            (ItemTrans::Color(c, sp), _) => {
                let first = t < sp;
                let x = if first { t / sp.max(1e-6) } else { (1.0 - t) / (1.0 - sp).max(1e-6) }.clamp(0.0, 1.0);
                let k = x * x * (3.0 - 2.0 * x);
                Anim { opacity: if first == showing { 0.0 } else { 1.0 }, color: Some((c, k)), ..Self::still(true) }
            }
        }
    }
}

/// The item's transition for showing / hiding: (transition id, duration ms).
fn item_transition(it: &obsr_core::SceneItem, show: bool) -> Option<(ItemTrans, u64)> {
    let t = it.extra.get(if show { "show_transition" } else { "hide_transition" })?;
    let id = t.get("id").and_then(|v| v.as_str()).unwrap_or("");
    if id.is_empty() {
        return None;
    }
    let ms = t
        .get("duration")
        .or_else(|| it.extra.get(if show { "show_transition_duration" } else { "hide_transition_duration" }))
        .and_then(|v| v.as_u64())
        .unwrap_or(300);
    let s = t.get("transition");
    let get = |k: &str| s.and_then(|s| s.get(k));
    let num = |k: &str, d: i64| get(k).and_then(|v| v.as_i64()).unwrap_or(d);
    let dir = match get("direction").and_then(|v| v.as_str()).unwrap_or("left") {
        "right" => (-1.0, 0.0),
        "up" => (0.0, 1.0),
        "down" => (0.0, -1.0),
        _ => (1.0, 0.0),
    };
    let kind = match id {
        "cut_transition" => ItemTrans::Cut,
        "slide_transition" => ItemTrans::Slide(dir),
        "swipe_transition" => ItemTrans::Swipe(dir, get("swipe_in").and_then(|v| v.as_bool()).unwrap_or(false)),
        "fade_to_color_transition" => ItemTrans::Color(num("color", 0xFF00_0000), num("switch_point", 50) as f32 / 100.0),
        _ => ItemTrans::Fade,
    };
    Some((kind, ms))
}

fn item_anim(scene: &str, it: &obsr_core::SceneItem) -> Anim {
    let mut g = ITEM_VIS.lock();
    let map = g.get_or_insert_with(HashMap::new);
    let e = map.entry((scene.to_string(), it.id)).or_insert((it.visible, None));
    if e.0 != it.visible {
        e.0 = it.visible;
        e.1 = item_transition(it, it.visible).map(|(k, ms)| (std::time::Instant::now(), it.visible, ms.max(1), k));
    }
    let Some((start, showing, ms, kind)) = e.1 else {
        return Anim::still(it.visible);
    };
    let t = start.elapsed().as_millis() as f32 / ms as f32;
    if t >= 1.0 {
        e.1 = None;
        return Anim::still(it.visible);
    }
    Anim::at(kind, showing, t)
}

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
        let (src_name, visible) = {
            let it = &c.scenes[sc].items[idx];
            (it.source.clone(), it.visible)
        };
        let Some(src) = c.source(&src_name).cloned() else {
            continue;
        };
        if src.kind == SourceKind::Group {
            // libobs resize_group, then keep the items where they were on screen
            let old = c.group_size(&src_name).unwrap_or(canvas);
            let f = |c: &SceneCollection, n: &str| source_size(c, n, sizes, canvas);
            // obs_sceneitem_defer_group_resize_begin/end while a child is stretched
            let hold = DEFER_GROUP_RESIZE.load(std::sync::atomic::Ordering::Relaxed);
            if let Some((min, (nw, nh))) = (!hold).then(|| c.resize_group(&src_name, &f)).flatten() {
                let it = &mut c.scenes[sc].items[idx];
                if it.needs_update(old.0, old.1) || it.box_scale == obsr_core::Vec2::ZERO {
                    it.update_transform(old.0, old.1);
                }
                let world = it.draw_transform.apply(min);
                it.pos = obsr_core::Vec2::ZERO;
                it.update_transform(nw, nh);
                let o = it.draw_transform.apply(obsr_core::Vec2::ZERO);
                it.pos = obsr_core::Vec2::new(world.x - o.x, world.y - o.y);
                it.update_transform(nw, nh);
            }
        }
        let (w, h) = source_size(c, &src_name, sizes, canvas);
        let src = c.source(&src_name).cloned().unwrap_or(src);
        let fx = obsr_core::video_filters::build_effect(&src.filters, w, h);
        let scaled = obsr_core::video_filters::resolve_scale(&fx.scale, fx.scale_to, w, h, canvas);
        let (lw, lh) = scaled.map(|s| s.0).unwrap_or((w, h));
        let it = &mut c.scenes[sc].items[idx];
        if it.needs_update(lw, lh) || it.box_scale == obsr_core::Vec2::ZERO {
            it.update_transform(lw, lh);
        }
        let _ = visible;
        let anim = item_anim(scene, it);
        if !anim.draw || !src.enabled || w == 0 || h == 0 {
            continue;
        }
        let base_opacity = opacity;
        let opacity = opacity * anim.opacity;
        let mut crop = it.total_crop();
        let (sw, sh) = (w.saturating_sub(crop.left + crop.right) as f32, h.saturating_sub(crop.top + crop.bottom) as f32);
        let pre = if (lw, lh) != (w, h) {
            Affine2::IDENTITY.scale(lw as f32 / w as f32, lh as f32 / h as f32)
        } else {
            Affine2::IDENTITY
        };
        let transform = pre
            .then(Affine2::IDENTITY.translate(anim.shift.0 * sw, anim.shift.1 * sh))
            .then(it.draw_transform)
            .then(parent);
        crop.left += (anim.cut[0] * sw) as u32;
        crop.top += (anim.cut[1] * sh) as u32;
        crop.right += (anim.cut[2] * sw) as u32;
        crop.bottom += (anim.cut[3] * sh) as u32;
        let effect_sampling = fx.scale.sampling;
        let mut effect = fx;
        if src.id == "game_capture"
            && !src
                .settings
                .get("allow_transparency")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        {
            effect.opaque = true;
        }
        crop.left += effect.extra_crop.left;
        crop.top += effect.extra_crop.top;
        crop.right += effect.extra_crop.right;
        crop.bottom += effect.extra_crop.bottom;
        let passes = obsr_core::video_filters::build_passes(&src.filters, w, h);
        // per-pixel work happens in the passes; the item keeps only geometry + opaque
        let effect = {
            let mut base = obsr_core::video_filters::VideoEffect::default();
            base.opaque = effect.opaque;
            base.undistort = scaled.map(|s| s.1).unwrap_or(0.0);
            base.linear_alpha = src.id == "ffmpeg_source"
                && src.setting_bool("linear_alpha").unwrap_or(false);
            base.has_shader_work().then_some(base)
        };
        // scale_filter draws with its own sampling (point stays point)
        let filter = match scaled.map(|_| effect_sampling) {
            Some(0) => ScaleFilter::Point,
            Some(2) => ScaleFilter::Bicubic,
            Some(3) => ScaleFilter::Lanczos,
            Some(4) => ScaleFilter::Area,
            Some(_) => ScaleFilter::Bilinear,
            None => it.scale_filter,
        };
        let (blend, srgb_off) = (it.blend, it.srgb_off());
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
                    let def = obsr_core::source::color_source_defaults(&src.id).0 as i64;
                    (obs_color(src.setting_i64("color").unwrap_or(def)), w, h)
                });
                out.push(Flat {
                    settings_key: serde_json::to_string(&src.settings).unwrap_or_default(),
                    source: src_name,
                    source_id: src.id.clone(),
                    transform,
                    crop,
                    filter,
                    blend,
                    srgb_off,
                    opacity,
                    color,
                    effect,
                    passes,
                    luma: None,
                    deint: src
                        .extra
                        .get("deinterlace_mode")
                        .and_then(|v| v.as_i64())
                        .filter(|m| (1..=8).contains(m))
                        .map(|m| {
                            let order = src
                                .extra
                                .get("deinterlace_field_order")
                                .and_then(|v| v.as_i64());
                            (m as u8, order == Some(1))
                        }),
                    layer: 0,
                });
            }
        }
        if let Some((c, k)) = anim.color.filter(|c| c.1 > 0.0) {
            // fade_to_color_transition
            out.push(Flat {
                settings_key: String::new(),
                source: "\u{1}fade-color".into(),
                source_id: "color_source_v3".into(),
                transform,
                crop: Default::default(),
                filter: ScaleFilter::Disable,
                blend,
                srgb_off,
                opacity: base_opacity * k,
                color: Some((obs_color(c), sw as u32, sh as u32)),
                effect: None,
                passes: Vec::new(),
                luma: None,
                deint: None,
                layer: 0,
            });
        }
    }
}

type TexT = windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

use crate::luma_wipes::WIPES as WIPE_FILES;

/// Luma wipe image: the files bundled with OBS (a custom name is looked up in
/// an OBS installation).
fn load_luma(dev: &Device, name: &str, canvas: (u32, u32)) -> Option<TexT> {
    for base in [
        std::env::var_os("ProgramFiles").map(PathBuf::from),
        Some(PathBuf::from("C:\\Program Files")),
    ]
    .into_iter()
    .flatten()
    {
        if WIPE_FILES.iter().any(|w| w.0 == name) {
            break; // bundled
        }
        let p = base
            .join("obs-studio/data/obs-plugins/obs-transitions/luma_wipes")
            .join(name);
        if let Ok((t, _, _)) = crate::image::load(dev, &p) {
            return Some(t);
        }
    }
    if let Some((t, w, h)) = WIPE_FILES
        .iter()
        .find(|x| x.0 == name)
        .and_then(|x| crate::image::decode_bytes(x.1).ok())
    {
        return crate::text::upload(dev, w, h, &t).ok();
    }
    let (w, h) = ((canvas.0 / 4).max(16), (canvas.1 / 4).max(16));
    let gray = obsr_core::transition::luma_pattern(name, w, h);
    let bgra: Vec<u8> = gray.iter().flat_map(|&g| [g, g, g, 255]).collect();
    crate::text::upload(dev, w, h, &bgra).ok()
}

/// The media of a running stinger transition.
struct StingerRun {
    id: u64,
    dec: crate::ffmpeg_in::FfmpegVideoIn,
    /// what is drawn on top (None with the mask-only layout)
    tex: Option<(TexT, u32, u32)>,
    /// track matte as a gray texture
    matte: Option<TexT>,
    last: u64,
}

impl StingerRun {
    /// Upload the newest frame, split into stinger and matte halves.
    fn update(&mut self, dev: &Device, layout: Option<obsr_core::transition::Matte>) {
        use obsr_core::transition::Matte;
        let ser = self.dec.serial();
        if ser == self.last {
            return;
        }
        self.last = ser;
        let (mut tex, mut matte) = (None, None);
        self.dec.with_frame(|f| {
            let (w, h) = (f.width, f.height);
            let part = |x0: u32, y0: u32, pw: u32, ph: u32| -> Vec<u8> {
                let mut v = Vec::with_capacity((pw * ph * 4) as usize);
                for y in y0..y0 + ph {
                    let o = ((y * w + x0) * 4) as usize;
                    v.extend_from_slice(&f.bgra[o..o + (pw * 4) as usize]);
                }
                v
            };
            let gray = |mut v: Vec<u8>| {
                for p in v.chunks_exact_mut(4) {
                    let l = (p[2] as f32 * 0.2126 + p[1] as f32 * 0.7152 + p[0] as f32 * 0.0722).round() as u8;
                    p[..3].fill(l);
                    p[3] = 255;
                }
                v
            };
            let up = |pw: u32, ph: u32, v: &[u8]| crate::text::upload(dev, pw, ph, v).ok();
            match layout {
                None => tex = up(w, h, &f.bgra).map(|t| (t, w, h)),
                Some(Matte::Mask) => matte = up(w, h, &gray(f.bgra.clone())),
                Some(Matte::Horizontal) if w >= 2 => {
                    tex = up(w / 2, h, &part(0, 0, w / 2, h)).map(|t| (t, w / 2, h));
                    matte = up(w / 2, h, &gray(part(w / 2, 0, w / 2, h)));
                }
                Some(_) if h >= 2 => {
                    tex = up(w, h / 2, &part(0, 0, w, h / 2)).map(|t| (t, w, h / 2));
                    matte = up(w, h / 2, &gray(part(0, h / 2, w, h / 2)));
                }
                Some(_) => {}
            }
        });
        self.tex = tex;
        self.matte = matte;
    }
}

/// ffmpeg input arguments of a stinger's media.
fn stinger_args(s: &obsr_core::transition::Stinger) -> Vec<String> {
    let mut a = vec!["-re".to_string()];
    let d = crate::ffmpeg_in::probe(&s.path).decoder_args();
    if d.is_empty() && s.hw_decode {
        a.extend(["-hwaccel".into(), "auto".into()]);
    }
    a.extend(d);
    a.extend(["-i".into(), s.path.clone()]);
    a
}

fn to_items<'a>(
    flat: &'a [Flat],
    frames: &'a HashMap<&str, (TexT, u32, u32)>,
    image_frames: &'a HashMap<String, (TexT, u32, u32)>,
    luma_tex: Option<&'a TexT>,
    aux: &'a HashMap<String, Option<TexT>>,
    slide: &'a HashMap<String, (TexT, u32, u32, f32, u8)>,
) -> Vec<DrawItem<'a>> {
    let get = |p: &str| aux.get(p).and_then(|t| t.as_ref());
    let time = now_ns() as f64 / 1e9;
    flat.iter()
        .filter(|f| f.opacity > 0.0)
        .filter_map(|f| {
            let source = if let Some((rgba, w, h)) = f.color {
                DrawSource::Color {
                    rgba,
                    width: w,
                    height: h,
                }
            } else {
                let (t, w, h) = frames
                    .get(f.source.as_str())
                    .or_else(|| image_frames.get(&f.source))?;
                DrawSource::Texture {
                    texture: t,
                    width: *w,
                    height: *h,
                }
            };
            let item = DrawItem {
                source,
                transform: f.transform,
                crop: f.crop,
                filter: f.filter,
                blend: f.blend,
                opacity: f.opacity,
                effect: f.effect.as_ref(),
                passes: f
                    .passes
                    .iter()
                    .map(|e| crate::compositor::Pass {
                        effect: e,
                        mask: e
                            .mask
                            .as_ref()
                            .and_then(|(p, k, c)| get(p).map(|t| (t, *k, *c))),
                        clut: e.clut.as_ref().and_then(|(p, a)| get(p).map(|t| (t, *a))),
                    })
                    .collect(),
                key: &f.source,
                deinterlace: f.deint,
                layer: f.layer,
                time,
                luma: match (f.luma, luma_tex) {
                    (Some((t, s, i)), Some(lt)) => Some((lt, t, s, i)),
                    _ => None,
                },
                mask: f
                    .effect
                    .as_ref()
                    .and_then(|e| e.mask.as_ref())
                    .and_then(|(p, k, c)| get(p).map(|t| (t, *k, *c))),
                clut: f
                    .effect
                    .as_ref()
                    .and_then(|e| e.clut.as_ref())
                    .and_then(|(p, a)| get(p).map(|t| (t, *a))),
                // game_capture "premultiplied_alpha" (with transparency)
                srgb_off: f.srgb_off,
                gamma_alpha: !(f.source_id.starts_with("color_source") || f.source_id.starts_with("text_")),
                premultiplied: f.source_id == "game_capture"
                    && f.settings_key.contains("\"premultiplied_alpha\":true")
                    && f.settings_key.contains("\"allow_transparency\":true"),
            };
            // slideshow transition: draw the previous image too
            let Some((pt, pw, ph, p, kind)) = slide.get(&f.source) else {
                return Some(vec![item]);
            };
            let prev_src = DrawSource::Texture {
                texture: pt,
                width: *pw,
                height: *ph,
            };
            let mut prev = DrawItem {
                source: prev_src,
                mask: item.mask,
                clut: item.clut,
                luma: item.luma,
                passes: item.passes.clone(),
                key: "\u{1}slide-prev",
                ..item
            };
            let mut cur = item;
            match kind {
                0 => cur.opacity *= p,
                // transition to nothing (slide show end / stop): fade out
                3 => {
                    cur.opacity *= 1.0 - p;
                    return Some(vec![cur]);
                }
                _ => {
                    // clip by cropping: previous leaves to the left (slide) or stays
                    // (swipe); the new image enters from the right
                    let d = (*pw as f32 * p).round() as u32;
                    if *kind == 2 {
                        prev.crop.left += d.min(pw.saturating_sub(1));
                    }
                    let (cw, _) = match cur.source {
                        DrawSource::Texture { width, height, .. } => (width, height),
                        DrawSource::Color { width, height, .. } => (width, height),
                    };
                    let shown = ((cw as f32 * p).round() as u32).clamp(1, cw);
                    cur.crop.right += cw - shown;
                    cur.transform = Affine2::IDENTITY
                        .translate((cw - shown) as f32, 0.0)
                        .then(cur.transform);
                }
            }
            Some(vec![prev, cur])
        })
        .flatten()
        .collect()
}

fn graphics_thread(shared: &Arc<Shared>) -> windows::core::Result<()> {
    let engine_handle = EngineHandle {
        shared: shared.clone(),
    };
    crate::wasapi::com_init();
    let dev = Device::new()?;
    *shared.gpu_device.lock() = Some(crate::native_out::Gpu(dev.clone()));
    let p = shared.profile.lock().clone();
    let mut canvas = (p.base_width, p.base_height);
    let mut output = (p.output_width, p.output_height);
    let mut color = obsr_core::color::VideoColor::from_profile(&p);
    let mut fps = (p.fps_num, p.fps_den);
    let mut comp = Compositor::with_color(&dev, canvas, output, color)?;
    let mut aux_tex: HashMap<String, Option<TexT>> = HashMap::new();
    let mut mv_index = 0usize;
    let mut slide_fx: HashMap<String, (TexT, u32, u32, f32, u8)> = HashMap::new();
    // Render Delay (gpu_delay filter): per source queue of (time, copy) plus spare textures
    // media sources shown last frame (restart_on_activate)
    let mut media_active: std::collections::HashSet<String> = Default::default();
    let mut delay_bufs: HashMap<
        String,
        (
            std::collections::VecDeque<(u64, TexT)>,
            Vec<TexT>,
            (TexT, u32, u32),
        ),
    > = HashMap::new();
    let mut video = Arc::new(VideoOutput::open(VideoOutputInfo {
        name: "main".into(),
        format: color.format,
        width: output.0,
        height: output.1,
        fps_num: p.fps_num,
        fps_den: p.fps_den,
        cache_size: 6,
    }));
    *shared.video.lock() = Some(video.clone());
    let mut interval = video.info().frame_time_ns();
    let mut captures: HashMap<String, (String, Option<AnyCapture>)> = HashMap::new();
    // decoded images by path (image_source / slideshow)
    type Tex = windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
    let mut images: HashMap<PathBuf, Option<Vec<crate::image::AnimFrame>>> = HashMap::new();
    // slide shows: name -> (settings json, files, state, active, control)
    let mut slides: HashMap<
        String,
        (
            String,
            Vec<PathBuf>,
            obsr_core::slideshow::Slideshow,
            bool,
            Arc<crate::mf_media::MediaCtl>,
        ),
    > = HashMap::new();
    let mut slide_tick = now_ns();
    let t_start = now_ns();
    // media / video capture devices decoded by ffmpeg: name -> (input key, decoder, texture, serial)
    let mut media: HashMap<
        String,
        (
            String,
            crate::mf_capture::VideoIn,
            Option<(Tex, u32, u32)>,
            u64,
        ),
    > = HashMap::new();
    let mut media_check = 0u32;
    let mut media_scene = String::new();
    // luma wipe image (name, texture) and the running stinger video
    let mut luma_tex: Option<(String, Tex)> = None;
    let mut stinger: Option<StingerRun> = None;
    // browser sources (WebView2): name -> (settings, browser, texture, serial)
    let mut browsers: HashMap<
        String,
        (
            crate::browser::BrowserSettings,
            crate::browser::BrowserSource,
            Option<(Tex, u32, u32)>,
            u64,
        ),
    > = HashMap::new();
    let mut browser_check = 0u32;
    // script-defined sources: name -> (texture, serial)
    let mut script_tex: HashMap<String, (Option<(Tex, u32, u32)>, u64)> = HashMap::new();
    // obs-browser events: last frontend state and per-source active flag
    let mut browser_state = crate::browser_api::State::read(&engine_handle);
    let mut browser_active: Vec<String> = Vec::new();
    let mut browser_was_active: HashMap<String, bool> = HashMap::new();
    // rendered text by source name: (style, texture)
    let mut texts: HashMap<String, (crate::text::TextStyle, Option<(Tex, u32, u32)>)> =
        HashMap::new();
    let mut next = now_ns();
    let mut frame_count = 0u64;
    let mut fps_t0 = now_ns();
    let mut last_preview = 0u64;
    let mut preview_serial = 0u64;

    while !shared.stop.load(Ordering::Relaxed) {
        // obs_reset_video: video settings changed while nothing is using
        // the video output -> rebuild the canvas, conversion and video-io
        if frame_count % 30 == 0 {
            let p = shared.profile.lock().clone();
            let want = (
                (p.base_width, p.base_height),
                (p.output_width, p.output_height),
                obsr_core::color::VideoColor::from_profile(&p),
                (p.fps_num, p.fps_den),
            );
            let idle = shared.outputs.lock().is_empty() && shared.virtualcam.lock().is_none();
            if want != (canvas, output, color, fps) && idle && p.fps_num > 0 {
                match Compositor::with_color(&dev, want.0, want.1, want.2) {
                    Ok(c) => {
                        (canvas, output, color, fps) = want;
                        comp = c;
                        video = Arc::new(VideoOutput::open(VideoOutputInfo {
                            name: "main".into(),
                            format: color.format,
                            width: output.0,
                            height: output.1,
                            fps_num: fps.0,
                            fps_den: fps.1,
                            cache_size: 6,
                        }));
                        *shared.video.lock() = Some(video.clone());
                        interval = video.info().frame_time_ns();
                        next = now_ns();
                        log::info!(
                            "video reset: {}x{} -> {}x{} {:?} {:?}",
                            canvas.0,
                            canvas.1,
                            output.0,
                            output.1,
                            color.format,
                            color.space
                        );
                    }
                    Err(e) => log::warn!("video reset failed: {e}"),
                }
            }
        }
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

        // ---- image sources: resolve current file, decode on first use
        slide_fx.clear();
        let mut image_frames: HashMap<String, (Tex, u32, u32)> = {
            let c = shared.collection.lock();
            let ms = (now_ns() - t_start) / 1_000_000;
            let mut out = HashMap::new();
            let mut used = Vec::new();
            let dt = ((now_ns() - slide_tick) as f64 / 1e9) as f32;
            slide_tick = now_ns();
            let from = shared.transition.lock().as_ref().map(|t| t.from.clone());
            let shown = active_video_sources(&c, from.as_deref());
            let showing = showing_video_sources(&c, from.as_deref());
            slides.retain(|n, _| c.source(n).is_some_and(|s| s.id.starts_with("slideshow")));
            let mut slide_view: HashMap<String, (Option<PathBuf>, Option<(PathBuf, f32, u8)>)> =
                HashMap::new();
            for src in c.sources.iter().filter(|s| s.id.starts_with("slideshow")) {
                use obsr_core::slideshow::{Config, Slideshow};
                let key = serde_json::to_string(&src.settings).unwrap_or_default();
                let e = slides.entry(src.name.clone()).or_insert_with(|| {
                    let files = crate::image::slideshow_files(&src.settings);
                    let ss = Slideshow::new(Config::from_settings(&src.settings), files.len(), now_ns() as u64);
                    let ctl = shared.media_ctl(&src.name);
                    ctl.queue.store(true, std::sync::atomic::Ordering::Relaxed);
                    (key.clone(), files, ss, false, ctl)
                });
                if e.0 != key {
                    e.1 = crate::image::slideshow_files(&src.settings);
                    e.2.update(Config::from_settings(&src.settings), e.1.len());
                    e.0 = key;
                }
                let act = shown.iter().any(|n| n == &src.name);
                let vis = showing.iter().any(|n| n == &src.name);
                if act != e.3 {
                    if act {
                        e.2.activate();
                    } else {
                        e.2.deactivate();
                    }
                    e.3 = act;
                }
                let cmds: Vec<u8> = std::mem::take(&mut *e.4.cmds.lock());
                for k in cmds {
                    use crate::mf_media::cmd;
                    match k {
                        cmd::PLAY => e.2.play_pause(false),
                        cmd::PAUSE => e.2.play_pause(true),
                        cmd::STOP => e.2.stop(),
                        cmd::RESTART => e.2.restart(),
                        cmd::NEXT => e.2.next_slide(),
                        cmd::PREVIOUS => e.2.previous_slide(),
                        // hotkeys (obs-slideshow-mk2.c): only while showing,
                        // next / previous only in manual mode
                        HK_PLAY_PAUSE if vis => {
                            let p = !e.2.paused();
                            e.2.play_pause(p)
                        }
                        HK_RESTART if vis => e.2.restart(),
                        HK_STOP if vis => e.2.stop(),
                        HK_NEXT if vis && e.2.manual() => e.2.next_slide(),
                        HK_PREVIOUS if vis && e.2.manual() => e.2.previous_slide(),
                        _ => {}
                    }
                }
                e.2.tick(dt);
                use std::sync::atomic::Ordering::Relaxed;
                e.4.state.store(e.2.state, Relaxed);
                e.4.slide.store(e.2.current_index() as i64, Relaxed);
                e.4.slide_total.store(e.2.total_files() as i64, Relaxed);
                let v = e.2.view();
                let f = |i: Option<usize>| i.and_then(|i| e.1.get(i).cloned());
                let (to, from) = (f(v.to), f(v.from));
                let fx = match (&to, from) {
                    (Some(_), Some(p)) if v.progress < 1.0 && v.kind != 0 => {
                        Some((p, v.progress, v.kind - 1))
                    }
                    _ => None,
                };
                // to nothing (do_transition to_null): the old image fades out
                let out_fx = (to.is_none() && v.progress < 1.0 && v.kind != 0)
                    .then(|| f(v.from))
                    .flatten();
                let fx = fx.or_else(|| out_fx.clone().map(|p| (p, v.progress, 3)));
                let cur = to.or(out_fx);
                // images are drawn inside the "use_custom_size" box; an
                // invalid size gives a 0x0 source (ss_update)
                let boxed = |p: Option<PathBuf>| {
                    let (w, h) = e.2.cfg.size?;
                    p.map(|p| PathBuf::from(format!("{}\u{1}{w}x{h}", p.display())))
                };
                let fx = fx.and_then(|(p, a, k)| boxed(Some(p)).map(|p| (p, a, k)));
                slide_view.insert(src.name.clone(), (boxed(cur), fx));
            }
            for src in c
                .sources
                .iter()
                .filter(|s| s.id == "image_source" || s.id.starts_with("slideshow"))
            {
                let path = if src.id.starts_with("slideshow") {
                    slide_view.get(&src.name).and_then(|v| v.0.clone())
                } else {
                    crate::image::current_file(&src.id, &src.settings, ms)
                };
                let Some(mut path) = path else {
                    continue;
                };
                if src.id == "image_source" && src.setting_bool("linear_alpha").unwrap_or(false) {
                    let mut k = path.into_os_string();
                    k.push("\u{2}lin");
                    path = k.into();
                }
                // image_source "unload": free the image while it is not shown
                if src.id == "image_source"
                    && src.setting_bool("unload").unwrap_or(false)
                    && !showing.contains(&src.name)
                {
                    continue;
                }
                let img = images.entry(path.clone()).or_insert_with(|| {
                    load_image_key(&dev, &path)
                        .map_err(|e| log::warn!("image {}: {e}", path.display()))
                        .ok()
                });
                if let Some(i) = img.as_ref().and_then(|f| crate::image::anim_frame(f, ms)) {
                    out.insert(src.name.clone(), i);
                }
                if let Some((prev, p, kind)) =
                    slide_view.get(&src.name).and_then(|v| v.1.clone())
                {
                    let pi = images
                        .entry(prev.clone())
                        .or_insert_with(|| load_image_key(&dev, &prev).ok());
                    if let Some((t, w, h)) =
                        pi.as_ref().and_then(|f| crate::image::anim_frame(f, ms))
                    {
                        slide_fx.insert(src.name.clone(), (t, w, h, p, kind));
                    }
                    used.push(prev);
                }
                used.push(path);
            }
            // MEMORY: free images no source shows any more
            images.retain(|k, _| used.contains(k));
            // text sources: re-render only when the style changes
            let mut live = Vec::new();
            for src in c
                .sources
                .iter()
                .filter(|s| s.id.starts_with("text_gdiplus") || s.id.starts_with("text_ft2"))
            {
                let st = crate::text::TextStyle::from_source(&src.id, &src.settings);
                let e = texts.entry(src.name.clone()).or_insert((st.clone(), None));
                if e.1.is_none() || e.0 != st {
                    let (w, h, px) = crate::text::render(&st);
                    e.1 = crate::text::upload(&dev, w, h, &px).ok().map(|t| (t, w, h));
                    e.0 = st;
                }
                if let Some(t) = &e.1 {
                    out.insert(src.name.clone(), t.clone());
                }
                live.push(src.name.clone());
            }
            texts.retain(|k, _| live.contains(k));
            // browser sources: (re)start when settings change; "shutdown when
            // not visible" ones only run while in the program scene
            browser_check += 1;
            if browser_check % 15 == 1 {
                let from = shared.transition.lock().as_ref().map(|t| t.from.clone());
                let active: Vec<String> = active_video_sources(&c, from.as_deref());
                browser_active = active.clone();
                let wanted: Vec<(String, crate::browser::BrowserSettings)> = c
                    .sources
                    .iter()
                    .filter(|s| s.id == "browser_source")
                    .filter(|s| {
                        !s.settings
                            .get("shutdown")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false)
                            || active.contains(&s.name)
                    })
                    .map(|s| {
                        (
                            s.name.clone(),
                            crate::browser::BrowserSettings::from_settings(&s.settings),
                        )
                    })
                    .collect();
                browsers.retain(|k, v| wanted.iter().any(|(n, st)| n == k && *st == v.0));
                browser_was_active.retain(|k, _| browsers.contains_key(k));
                for (n, st) in wanted {
                    browsers.entry(n).or_insert_with(|| {
                        (
                            st.clone(),
                            crate::browser::BrowserSource::start(st),
                            None,
                            0,
                        )
                    });
                }
            }
            for (name, b) in browsers.iter_mut() {
                let f = b.1.frame.lock();
                if f.serial != b.3
                    && f.width > 0
                    && f.bgra.len() == (f.width * f.height * 4) as usize
                {
                    let same = b.2.as_ref().map(|t| (t.1, t.2)) == Some((f.width, f.height));
                    if same {
                        let t = &b.2.as_ref().unwrap().0;
                        unsafe {
                            dev.context.UpdateSubresource(
                                t,
                                0,
                                None,
                                f.bgra.as_ptr() as _,
                                f.width * 4,
                                0,
                            )
                        };
                    } else {
                        b.2 = crate::text::upload(&dev, f.width, f.height, &f.bgra)
                            .ok()
                            .map(|t| (t, f.width, f.height));
                    }
                    b.3 = f.serial;
                }
                drop(f);
                if let Some(t) = &b.2 {
                    out.insert(name.clone(), t.clone());
                }
            }
            {
                let frames = shared.script_frames.lock();
                script_tex.retain(|k, _| frames.contains_key(k));
                for (name, f) in frames.iter() {
                    if f.width == 0 || f.bgra.len() != (f.width * f.height * 4) as usize {
                        continue;
                    }
                    let e = script_tex.entry(name.clone()).or_insert((None, 0));
                    if e.1 != f.serial {
                        e.1 = f.serial;
                        let same = e.0.as_ref().map(|t| (t.1, t.2)) == Some((f.width, f.height));
                        if same {
                            let t = &e.0.as_ref().unwrap().0;
                            unsafe {
                                dev.context.UpdateSubresource(t, 0, None, f.bgra.as_ptr() as _, f.width * 4, 0)
                            };
                        } else {
                            e.0 = crate::text::upload(&dev, f.width, f.height, &f.bgra)
                                .ok()
                                .map(|t| (t, f.width, f.height));
                        }
                    }
                    if let Some(t) = &e.0 {
                        out.insert(name.clone(), t.clone());
                    }
                }
            }
            drop(c);
            // obs-browser: page API calls, interact input, events
            {
                let mut frames = shared.browser_frames.lock();
                frames.retain(|k, _| browsers.contains_key(k));
                let mut pids = shared.browser_pids.lock();
                pids.clear();
                for (name, b) in browsers.iter() {
                    frames
                        .entry(name.clone())
                        .or_insert_with(|| b.1.frame.clone());
                    let pid = b.1.pid.load(Ordering::Relaxed);
                    if b.0.reroute_audio && pid != 0 {
                        pids.insert(name.clone(), pid);
                    }
                }
            }
            for (name, cmd) in std::mem::take(&mut *shared.browser_input.lock()) {
                if let Some(b) = browsers.get(&name) {
                    b.1.cmds.lock().push(cmd);
                }
            }
            for b in browsers.values() {
                let reqs = std::mem::take(&mut *b.1.requests.lock());
                if reqs.is_empty() {
                    continue;
                }
                let (h, cmds, level) = (engine_handle.clone(), b.1.cmds.clone(), b.0.control_level);
                // outputs may take a while to start: off the graphics thread
                let _ = std::thread::Builder::new()
                    .name("obs-browser api".into())
                    .spawn(move || {
                        for (id, m, a) in reqs {
                            let v = crate::browser_api::handle(&h, level, &m, &a);
                            cmds.lock().push(crate::browser::Cmd::reply(id, &v));
                        }
                    });
            }
            if browser_check % 15 == 1 && !browsers.is_empty() {
                let now = crate::browser_api::State::read(&engine_handle);
                let mut ev = crate::browser_api::events(&engine_handle, &browser_state, &now);
                browser_state = now;
                for (name, b) in browsers.iter() {
                    let act = browser_active.contains(name);
                    let mut mine: Vec<crate::browser::Cmd> = ev
                        .iter()
                        .map(|(n, d)| crate::browser::Cmd::event(n, d))
                        .collect();
                    let was = browser_was_active.insert(name.clone(), act);
                    // BrowserSource::SetActive: "restart_when_active" reloads
                    if act && was == Some(false) && b.0.restart_when_active {
                        mine.push(crate::browser::Cmd::Devtools(
                            "Page.reload".into(),
                            "{}".into(),
                        ));
                    }
                    if was != Some(act) {
                        mine.push(crate::browser::Cmd::event(
                            "obsSourceVisibleChanged",
                            &serde_json::json!({ "visible": act }),
                        ));
                        mine.push(crate::browser::Cmd::event(
                            "obsSourceActiveChanged",
                            &serde_json::json!({ "active": act }),
                        ));
                    }
                    b.1.cmds.lock().extend(mine);
                }
                ev.clear();
            }
            // ffmpeg-decoded inputs: only while shown (OBS "active")
            media_check += 1;
            // a scene change starts its media right away
            let scene_now = shared.collection.lock().current_program_scene.clone();
            if scene_now != media_scene {
                media_scene = scene_now;
                media_check = 1;
            }
            if media_check % 15 == 1 {
                let out_interval = {
                    let p = shared.profile.lock();
                    10_000_000 * p.fps_den.max(1) as i64 / p.fps_num.max(1) as i64
                };
                let wanted: Vec<(String, Vec<String>)> = {
                    let c = shared.collection.lock();
                    let from = shared.transition.lock().as_ref().map(|t| t.from.clone());
                    let mut list = active_audio_sources(&c, from.as_deref());
                    // win-dshow keeps the device open while the source exists
                    // unless "Deactivate when not showing" is checked
                    for s in &c.sources {
                        // vlc-video "Visibility Behavior": always_play keeps
                        // playing while hidden; pause_unpause keeps the reader
                        // (and its position) instead of restarting on show
                        let vlc_keep = s.id == "vlc_source"
                            && s.setting_str("playback_behavior").unwrap_or("stop_restart") != "stop_restart";
                        // ffmpeg_source_deactivate: without "restart on activate"
                        // and "close file when inactive" playback carries on hidden
                        let media_keep = s.id == "ffmpeg_source"
                            && !s.setting_bool("restart_on_activate").unwrap_or(true)
                            && !s.setting_bool("close_when_inactive").unwrap_or(false);
                        if (vlc_keep
                            || media_keep
                            || s.id == "dshow_input"
                                && !s
                                    .setting_bool("deactivate_when_not_showing")
                                    .unwrap_or(false))
                            && !list.iter().any(|x| x.name == s.name)
                        {
                            list.push(s.clone());
                        }
                    }
                    list.into_iter()
                        .filter(|s| matches!(s.id.as_str(), "ffmpeg_source" | "vlc_source" | "dshow_input"))
                        .filter_map(|s| {
                            // win-dshow "active" (Activate / Deactivate button)
                            if s.id == "dshow_input" && !s.setting_bool("active").unwrap_or(true) {
                                return None;
                            }
                            if s.id == "dshow_input" {
                                // capture devices are read in-process (win-dshow)
                                let dev =
                                    s.setting_str("video_device_id").unwrap_or("").to_string();
                                if dev.is_empty() {
                                    return None;
                                }
                                let m = crate::mf_capture::Mode::from_settings_fps(
                                    &s.settings,
                                    out_interval,
                                );
                                return Some((
                                    s.name,
                                    vec![
                                        crate::mf_capture::MF_MARK.to_string(),
                                        dev,
                                        format!("{:?}", m),
                                    ],
                                ));
                            }
                            // decoded in-process (Media Foundation); deinterlacing
                            // happens on the GPU like any async source
                            if let Some((path, looping, speed)) = (s.id == "ffmpeg_source")
                                .then(|| crate::mf_media::media_args(&s.settings))
                                .flatten()
                            {
                                return Some((
                                    s.name,
                                    vec![
                                        crate::mf_media::MEDIA_MARK.to_string(),
                                        path,
                                        looping.to_string(),
                                        speed.to_string(),
                                        // ffmpeg_source "YUV Color Range"
                                        s.settings.get("color_range").and_then(|v| v.as_i64()).unwrap_or(0).to_string(),
                                    ],
                                ));
                            }
                            let a = crate::ffmpeg_in::input_args(&s.id, &s.settings)?;
                            // the filter rides along as a trailing pseudo-arg (part of the restart key)
                            // deinterlacing is done on the GPU (obs-source-deinterlace)
                            Some((s.name, a))
                        })
                        .collect()
                };
                media.retain(|k, (key, _, _, _)| {
                    wanted
                        .iter()
                        .any(|(n, a)| n == k && &a.join("\u{1}") == key)
                });
                for (name, args) in &wanted {
                    if !media.contains_key(name)
                        && args.first().map(|a| a.as_str()) == Some(crate::mf_capture::MF_MARK)
                    {
                        let mode = {
                            let iv = {
                                let p = shared.profile.lock();
                                10_000_000 * p.fps_den.max(1) as i64 / p.fps_num.max(1) as i64
                            };
                            let c = shared.collection.lock();
                            c.source(name)
                                .map(|s| {
                                    crate::mf_capture::Mode::from_settings_fps(&s.settings, iv)
                                })
                                .unwrap_or_default()
                        };
                        let v = crate::mf_capture::MfVideoIn::start(&args[1], mode);
                        media.insert(
                            name.clone(),
                            (
                                args.join("\u{1}"),
                                crate::mf_capture::VideoIn::Mf(v),
                                None,
                                0,
                            ),
                        );
                        continue;
                    }
                    if !media.contains_key(name)
                        && args.first().map(|a| a.as_str()) == Some(crate::mf_media::MEDIA_MARK)
                    {
                        let dec = match crate::mf_media::MfMediaVideo::start(
                            &args[1],
                            args[2] == "true",
                            args.get(3).and_then(|v| v.parse().ok()).unwrap_or(100),
                            args.get(4).and_then(|v| v.parse().ok()).unwrap_or(0),
                            shared.media_ctl(name),
                        ) {
                            Ok(v) => Some(crate::mf_capture::VideoIn::Media(v)),
                            Err(e) => {
                                log::info!("media {name}: MF cannot open ({e}), using ffmpeg");
                                let src = {
                                    let c = shared.collection.lock();
                                    c.source(name).map(|s| (s.id.clone(), s.settings.clone()))
                                };
                                src.and_then(|(id, st)| crate::ffmpeg_in::input_args(&id, &st))
                                    .and_then(|input| {
                                        crate::ffmpeg_in::FfmpegVideoIn::start(
                                            &find_ffmpeg(),
                                            &input,
                                        )
                                        .ok()
                                    })
                                    .map(crate::mf_capture::VideoIn::Ff)
                            }
                        };
                        if let Some(d) = dec {
                            media.insert(name.clone(), (args.join("\u{1}"), d, None, 0));
                        }
                        continue;
                    }
                    if !media.contains_key(name) {
                        let (vf, input): (Vec<&String>, Vec<&String>) =
                            args.iter().partition(|a| a.starts_with('\u{2}'));
                        let input: Vec<String> = input.into_iter().cloned().collect();
                        let vf = vf
                            .first()
                            .map(|v| v.trim_start_matches('\u{2}').to_string());
                        match crate::ffmpeg_in::FfmpegVideoIn::start_vf(
                            &find_ffmpeg(),
                            &input,
                            vf.as_deref(),
                        ) {
                            Ok(v) => {
                                media.insert(
                                    name.clone(),
                                    (
                                        args.join("\u{1}"),
                                        crate::mf_capture::VideoIn::Ff(v),
                                        None,
                                        0,
                                    ),
                                );
                            }
                            Err(e) => log::warn!("media {name}: {e}"),
                        }
                    }
                }
            }
            for (name, (_, dec, tex, last)) in media.iter_mut() {
                let ser = dec.serial();
                if ser != *last {
                    *last = ser;
                    dec.with_frame(|f| {
                        let reuse =
                            matches!(tex, Some((_, w, h)) if *w == f.width && *h == f.height);
                        if !reuse {
                            *tex = crate::text::upload(&dev, f.width, f.height, &f.bgra)
                                .ok()
                                .map(|t| (t, f.width, f.height));
                        } else if let Some((t, _, _)) = tex {
                            comp.before_frame_update(name, t);
                            unsafe {
                                dev.context.UpdateSubresource(
                                    &*t,
                                    0,
                                    None,
                                    f.bgra.as_ptr() as _,
                                    f.width * 4,
                                    0,
                                )
                            };
                        }
                    });
                }
                if let Some(t) = tex {
                    out.insert(name.clone(), t.clone());
                }
            }
            out
        };

        // ---- snapshot scene(s) to draw
        let mut sizes: HashMap<String, (u32, u32)> = captures
            .iter()
            .filter_map(|(k, (_, c))| {
                c.as_ref()
                    .and_then(|c| c.frame(&dev))
                    .map(|(_, w, h)| (k.clone(), (w, h)))
            })
            .collect();
        for (k, (_, w, h)) in &image_frames {
            sizes.insert(k.clone(), (*w, *h));
        }
        shared.source_sizes.lock().clone_from(&sizes);
        let mut flat = Vec::new();
        let mut layers: Vec<(u8, Affine2, f32, Option<(f32, f32, bool)>)> = Vec::new();
        {
            let mut c = shared.collection.lock();
            let program = c.current_program_scene.clone();
            let mut tr = shared.transition.lock();
            let now = now_ns();
            let tbar = *shared.tbar.lock();
            let done = match tbar {
                Some(_) => tr.is_none(),
                None => tr
                    .as_ref()
                    .map(|t| t.kind.is_instant() || t.duration == 0 || now >= t.start + t.duration)
                    .unwrap_or(true),
            };
            if done {
                *tr = None;
                stinger = None; // MEMORY: decoder and textures of the last stinger
                flatten(
                    &mut c,
                    &program,
                    Affine2::IDENTITY,
                    1.0,
                    &sizes,
                    canvas,
                    0,
                    &mut flat,
                );
            } else {
                use obsr_core::transition::TransitionKind;
                let t = tr.as_mut().unwrap();
                let mut p = match tbar {
                    Some(v) => v,
                    None => ((now - t.start) as f64 / t.duration as f64) as f32,
                };
                // luma wipe: make sure the luma texture is loaded
                let mut luma_params = None;
                if let TransitionKind::LumaWipe {
                    image,
                    invert,
                    softness,
                } = &t.kind
                {
                    if luma_tex.as_ref().map(|(n, _)| n != image).unwrap_or(true) {
                        luma_tex = load_luma(&dev, image, canvas).map(|tx| (image.clone(), tx));
                    }
                    luma_params = Some((*softness, *invert));
                }
                // stinger: play the media; cut at the transition point
                if let TransitionKind::Stinger(st) = &t.kind {
                    if stinger.as_ref().map(|s| s.id != t.id).unwrap_or(true) {
                        stinger = crate::ffmpeg_in::FfmpegVideoIn::start(&find_ffmpeg(), &stinger_args(st))
                            .ok()
                            .map(|dec| StingerRun { id: t.id, dec, tex: None, matte: None, last: 0 });
                    }
                    if let Some(run) = stinger.as_mut() {
                        run.update(&dev, st.matte);
                        // the clock starts with the first decoded frame
                        if run.last == 0 && now < t.id + 2_000_000_000 && !run.dec.finished() {
                            t.start = now;
                            p = 0.0;
                        }
                    }
                    p = if p < t.point { 0.25 } else { 0.75 };
                    if let Some(run) = stinger.as_ref() {
                        luma_params = Some((-1.0, st.invert_matte));
                        luma_tex = run.matte.clone().map(|m| ("\u{1}matte".to_string(), m));
                    }
                }
                let (from, to) = (t.from.clone(), t.to.clone());
                let mut fr = t.kind.frame(p.min(1.0), canvas.0 as f32, canvas.1 as f32);
                // track matte before its first frame: the old scene only
                if matches!(&t.kind, TransitionKind::Stinger(s) if s.matte.is_some())
                    && stinger.as_ref().map(|s| s.matte.is_none()).unwrap_or(true)
                {
                    fr.layers.truncate(1);
                }
                // each scene into its own texture, combined by the transition
                for (k, (is_to, pl)) in fr.layers.into_iter().enumerate() {
                    let scene = if is_to { &to } else { &from };
                    let first = flat.len();
                    flatten(
                        &mut c,
                        scene,
                        Affine2::IDENTITY,
                        1.0,
                        &sizes,
                        canvas,
                        0,
                        &mut flat,
                    );
                    let slot = k as u8 + 1;
                    for f in &mut flat[first..] {
                        f.layer = slot;
                    }
                    let luma = match (pl.luma, luma_params) {
                        (Some(time), Some((soft, inv))) => Some((time, soft, inv)),
                        _ => None,
                    };
                    layers.push((slot, pl.transform, pl.opacity, luma));
                }
                let stinger_tex = match &t.kind {
                    TransitionKind::Stinger(_) => stinger.as_ref().and_then(|s| s.tex.as_ref()),
                    _ => None,
                };
                if let Some((tx, w, h)) = stinger_tex {
                    image_frames.insert("\u{1}stinger".into(), (tx.clone(), *w, *h));
                    let sx = canvas.0 as f32 / *w as f32;
                    let sy = canvas.1 as f32 / *h as f32;
                    flat.push(Flat {
                        source: "\u{1}stinger".into(),
                        source_id: "ffmpeg_source".into(),
                        settings_key: String::new(),
                        transform: Affine2 {
                            a: sx,
                            d: sy,
                            ..Affine2::IDENTITY
                        },
                        crop: Crop::default(),
                        filter: ScaleFilter::Bilinear,
                        blend: BlendType::Normal,
                        srgb_off: false,
                        opacity: 1.0,
                        color: None,
                        effect: None,
                        passes: Vec::new(),
                        luma: None,
                        deint: None,
                        layer: 0,
                    });
                }
                if let Some(col) = fr.overlay {
                    flat.push(Flat {
                        source: "\u{1}transition-overlay".into(),
                        source_id: "color_source".into(),
                        settings_key: String::new(),
                        transform: Affine2::IDENTITY,
                        crop: Crop::default(),
                        filter: ScaleFilter::Disable,
                        blend: BlendType::Normal,
                        srgb_off: false,
                        opacity: col[3],
                        color: Some(([col[0], col[1], col[2], 1.0], canvas.0, canvas.1)),
                        effect: None,
                        passes: Vec::new(),
                        luma: None,
                        deint: None,
                        layer: 0,
                    });
                }
            }
            // also keep captures alive for the studio-mode preview scene
            if c.current_scene != program {
                let ps = c.current_scene.clone();
                let mut tmp = Vec::new();
                flatten(
                    &mut c,
                    &ps,
                    Affine2::IDENTITY,
                    1.0,
                    &sizes,
                    canvas,
                    0,
                    &mut tmp,
                );
                for f in tmp {
                    if !flat.iter().any(|x| x.source == f.source) {
                        let mut f = f;
                        f.opacity = 0.0;
                        flat.push(f);
                    }
                }
            }
        }

        // ---- sync capture instances (create/destroy as sources appear/disappear)
        let wanted: HashMap<&str, &Flat> = flat
            .iter()
            .filter(|f| {
                f.source_id == "monitor_capture"
                    || f.source_id == "window_capture"
                    || f.source_id == "game_capture"
            })
            .map(|f| (f.source.as_str(), f))
            .collect();
        captures.retain(|k, _| wanted.contains_key(k.as_str()));
        for (name, f) in &wanted {
            let needs = captures
                .get(*name)
                .map(|(key, _)| key != &f.settings_key)
                .unwrap_or(true);
            if needs {
                let settings: serde_json::Map<String, serde_json::Value> =
                    serde_json::from_str(&f.settings_key).unwrap_or_default();
                let cursor = settings
                    .get("capture_cursor")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true)
                    && settings
                        .get("cursor")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                let mut return_any = false;
                let target = if f.source_id == "monitor_capture" {
                    capture::resolve_monitor(&settings).map(|m| CaptureTarget::Monitor(m.handle))
                } else {
                    // game_capture "any_fullscreen" (OBS default): hwnd 0, resolved by GameCapture
                    let mode = settings
                        .get("capture_mode")
                        .and_then(|v| v.as_str())
                        .unwrap_or("any_fullscreen");
                    if f.source_id == "game_capture" && mode == "any_fullscreen" {
                        return_any = true;
                    }
                    let key = if f.source_id == "game_capture" && mode == "hotkey" {
                        "hotkey_window"
                    } else {
                        "window"
                    };
                    settings
                        .get(key)
                        .and_then(|v| v.as_str())
                        .and_then(|id| {
                            let pr = settings
                                .get("priority")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(2);
                            capture::find_window_priority(id, pr)
                        })
                        .map(|w| CaptureTarget::Window(w.hwnd))
                };
                let target = if return_any {
                    Some(CaptureTarget::Window(0))
                } else {
                    target
                };
                // OBS "method": monitor 0 auto / 1 DXGI / 2 WGC; window 0 auto / 1 BitBlt / 2 WGC
                let method = settings.get("method").and_then(|v| v.as_i64()).unwrap_or(0);
                // choose_method: automatic is DXGI for displays and BitBlt for
                // windows, except window classes that need WGC
                let method = match (f.source_id.as_str(), method) {
                    ("monitor_capture", 0) => 1,
                    ("window_capture", 0) => {
                        let class = settings
                            .get("window")
                            .and_then(|v| v.as_str())
                            .and_then(|w| w.split(':').nth(1))
                            .map(|c| c.replace("#3A", ":"))
                            .unwrap_or_default();
                        if capture::wgc_class(&class) {
                            2
                        } else {
                            1
                        }
                    }
                    (_, m) => m,
                };
                let wgc = |t| match WgcCapture::start(&dev, t, cursor) {
                    Ok(c) => Some(AnyCapture::Wgc(c)),
                    Err(e) => {
                        log::warn!("capture {name}: {e}");
                        None
                    }
                };
                let cap = match (target, f.source_id.as_str(), method) {
                    (Some(CaptureTarget::Monitor(m)), "monitor_capture", 1) => {
                        match DxgiCapture::start(&dev, m) {
                            Ok(c) => Some(AnyCapture::Dxgi(c)),
                            Err(e) => {
                                log::warn!("DXGI capture {name}: {e}, falling back to WGC");
                                wgc(CaptureTarget::Monitor(m))
                            }
                        }
                    }
                    (Some(CaptureTarget::Window(h)), "window_capture", 1) => {
                        // BitBlt captures the client area (dc_capture on GetDC)
                        Some(AnyCapture::Gdi(GdiCapture::start(h, cursor, true)))
                    }
                    (Some(CaptureTarget::Window(h)), "game_capture", _) => {
                        let opts = crate::game_capture::GameOptions {
                            min_interval_us: if settings
                                .get("limit_framerate")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false)
                            {
                                let p = shared.profile.lock();
                                (1_000_000u64 * p.fps_den.max(1) as u64 / p.fps_num.max(1) as u64) as u32
                            } else {
                                0
                            },
                            hook_rate: settings
                                .get("hook_rate")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(1) as u8,
                        };
                        Some(AnyCapture::Game(GameCapture::start(h, cursor, opts)))
                    }
                    (Some(t), _, _) => wgc(t),
                    (None, _, _) => None,
                };
                captures.insert(name.to_string(), (f.settings_key.clone(), cap));
            }
        }

        // ---- media sources: activation restart and clear on end (obs-ffmpeg media-source)
        {
            let media = shared.media.lock().clone();
            let mut now_active = std::collections::HashSet::new();
            let mut hide = std::collections::HashSet::new();
            for f in flat.iter().filter(|f| f.source_id == "ffmpeg_source") {
                let Some(ctl) = media.get(&f.source) else {
                    continue;
                };
                let st: serde_json::Map<String, serde_json::Value> =
                    serde_json::from_str(&f.settings_key).unwrap_or_default();
                let b = |k: &str, d: bool| st.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
                if f.opacity > 0.0 && now_active.insert(f.source.clone()) {
                    if !media_active.contains(&f.source) && b("restart_on_activate", true) {
                        ctl.restart();
                    }
                }
                let s = ctl.state();
                if b("clear_on_media_end", true)
                    && (s == crate::mf_media::state::ENDED || s == crate::mf_media::state::STOPPED)
                {
                    hide.insert(f.source.clone());
                }
            }
            media_active = now_active;
            if !hide.is_empty() {
                flat.retain(|f| !hide.contains(&f.source));
            }
        }
        // ---- draw
        // ---- render delay: copy the current frame into the source's queue
        {
            let now = now_ns();
            let mut used = std::collections::HashSet::new();
            for f in &flat {
                let ms = f.effect.as_ref().map(|e| e.delay_ms).unwrap_or(0);
                if ms == 0 || !used.insert(f.source.clone()) {
                    continue;
                }
                let cur = captures
                    .get(&f.source)
                    .and_then(|(_, c)| c.as_ref().and_then(|c| c.frame(&dev)))
                    .or_else(|| image_frames.get(&f.source).cloned());
                let Some((t, w, h)) = cur else { continue };
                let (_, _, fmt) = crate::d3d::texture_size(&t);
                let e = delay_bufs
                    .entry(f.source.clone())
                    .or_insert_with(|| (Default::default(), Vec::new(), (t.clone(), w, h)));
                // reuse a spare texture of the same size if there is one
                let copy = match e
                    .1
                    .iter()
                    .position(|x| crate::d3d::texture_size(x) == (w, h, fmt))
                {
                    Some(i) => Some(e.1.swap_remove(i)),
                    None => dev
                        .texture(
                            w,
                            h,
                            fmt,
                            windows::Win32::Graphics::Direct3D11::D3D11_BIND_SHADER_RESOURCE,
                        )
                        .ok(),
                };
                if let Some(c) = copy {
                    unsafe { dev.context.CopyResource(&c, &t) };
                    e.0.push_back((now, c));
                }
                let due = now.saturating_sub(ms as u64 * 1_000_000);
                while e.0.len() > 1 && e.0[1].0 <= due {
                    let (_, old) = e.0.pop_front().unwrap();
                    e.1.push(old);
                }
                e.1.truncate(4); // MEMORY: few spares only
                if let Some((_, front)) = e.0.front() {
                    e.2 = (front.clone(), w, h);
                }
            }
            delay_bufs.retain(|k, _| used.contains(k)); // MEMORY: drop queues of removed filters
        }
        let mut frames: HashMap<
            &str,
            (
                windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
                u32,
                u32,
            ),
        > = captures
            .iter()
            .filter_map(|(k, (_, c))| {
                c.as_ref()
                    .and_then(|c| c.frame(&dev))
                    .map(|f| (k.as_str(), f))
            })
            .collect();
        for (k, (_, _, cur)) in &delay_bufs {
            frames.insert(k.as_str(), cur.clone());
        }
        // mask / LUT images used by filters (loaded once per path)
        for e in flat.iter().filter_map(|f| f.effect.as_ref()) {
            let paths = e
                .mask
                .iter()
                .map(|m| &m.0)
                .chain(e.clut.iter().map(|c| &c.0));
            for p in paths {
                if !aux_tex.contains_key(p) {
                    let t = if p.to_ascii_lowercase().ends_with(".cube") {
                        std::fs::read_to_string(p)
                            .ok()
                            .and_then(|t| obsr_core::lut::parse_cube(&t))
                            .and_then(|(n, d)| {
                                crate::text::upload(
                                    &dev,
                                    512,
                                    512,
                                    &obsr_core::lut::cube_to_tiles(n, &d),
                                )
                                .ok()
                            })
                    } else {
                        crate::image::load(&dev, std::path::Path::new(p))
                            .ok()
                            .map(|x| x.0)
                    };
                    aux_tex.insert(p.clone(), t);
                }
            }
        }
        let items = to_items(
            &flat,
            &frames,
            &image_frames,
            luma_tex.as_ref().map(|(_, t)| t),
            &aux_tex,
            &slide_fx,
        );
        let lt = luma_tex.as_ref().map(|(_, t)| t);
        let specs: Vec<crate::compositor::LayerSpec> = layers
            .iter()
            .map(
                |&(slot, transform, opacity, l)| crate::compositor::LayerSpec {
                    slot,
                    transform,
                    opacity,
                    luma: match (l, lt) {
                        (Some((t, s, i)), Some(x)) => Some((x, t, s, i)),
                        _ => None,
                    },
                },
            )
            .collect();
        comp.render_scene_layers(&items, &specs)?;
        drop(items);
        let live: Vec<_> = frames.values().map(|(t, _, _)| t.clone()).collect();
        comp.trim_cache(&live);
        comp.convert_output();
        // texture encoders (gpu_encode_thread)
        let feeds: Vec<_> = {
            let mut f = shared.gpu_feeds.lock();
            f.retain(|x| !x.closed.load(Ordering::Relaxed));
            f.clone()
        };
        for f in &feeds {
            f.submit(&mut comp, &dev);
        }
        let raw = video.raw_active();
        comp.download(raw, |planes| {
            if let Some(l) = video.lock_frame(count, frame_ts) {
                {
                    let mut f = l.frame();
                    for (d, s) in f.data.iter_mut().zip(planes) {
                        if d.len() == s.len() {
                            d.copy_from_slice(s);
                        }
                    }
                }
                l.unlock();
            }
        })?;

        // ---- preview (<= 30 fps)
        if now_ns() - last_preview >= 33_000_000 {
            last_preview = now_ns();
            let (w, h, rgba) = comp.preview(960)?;
            preview_serial += 1;
            *shared.preview.lock() = PreviewFrame {
                width: w,
                height: h,
                rgba,
                serial: preview_serial,
            };
            // single-source renders: screenshots and source projectors
            // (obs_source_video_render into a texrender, like obs-websocket)
            {
                let shots: Vec<ShotReq> = std::mem::take(&mut *shared.shot_reqs.lock());
                let views: Vec<String> = shared.source_views.lock().keys().cloned().collect();
                let jobs = shots
                    .into_iter()
                    .map(|r| (r.source, Some(r.tx)))
                    .chain(views.into_iter().map(|v| (v, None)));
                for (name, tx) in jobs {
                    let mut pf = Vec::new();
                    let size = {
                        let mut c = shared.collection.lock();
                        flatten_source(&mut c, &name, &sizes, canvas, &mut pf)
                    };
                    let Some((sw, sh)) = size else {
                        if let Some(tx) = tx {
                            let _ = tx.send(None);
                        }
                        continue;
                    };
                    let items = to_items(&pf, &frames, &image_frames, None, &aux_tex, &slide_fx);
                    comp.render_scene(&items)?;
                    drop(items);
                    match tx {
                        Some(tx) => {
                            let (w, h, rgba) = comp.preview(canvas.0)?;
                            let _ = tx.send(Some((sw, sh, w, h, rgba)));
                        }
                        None => {
                            let (w, h, rgba) = comp.preview(960)?;
                            let (w, h, rgba) = crate::shot::resize_rgba(
                                &rgba,
                                w,
                                h,
                                sw.min(960).max(1),
                                ((sh as u64 * sw.min(960) as u64) / sw.max(1) as u64).max(1) as u32,
                            );
                            if let Some(v) = shared.source_views.lock().get_mut(&name) {
                                *v = PreviewFrame {
                                    width: w,
                                    height: h,
                                    rgba,
                                    serial: preview_serial,
                                };
                            }
                        }
                    }
                }
            }
            // virtual camera fed from the preview / a scene / a source
            let vsel = VCAM_SOURCE.lock().clone();
            let vcam = shared.virtualcam.lock().as_ref().map(|v| v.1.clone());
            if let (Some(sel), Some(vc)) = (vsel, vcam) {
                let name = if sel == "\u{1}preview" {
                    shared.collection.lock().current_scene.clone()
                } else {
                    sel
                };
                let mut pf = Vec::new();
                let size = {
                    let mut c = shared.collection.lock();
                    flatten_source(&mut c, &name, &sizes, canvas, &mut pf)
                };
                if size.is_some() {
                    let items = to_items(&pf, &frames, &image_frames, None, &aux_tex, &slide_fx);
                    comp.render_scene(&items)?;
                    drop(items);
                    let (w, h, mut rgba) = comp.preview(canvas.0)?;
                    let (ow, oh) = {
                        let p = shared.profile.lock();
                        (p.output_width.max(2), p.output_height.max(2))
                    };
                    if (w, h) != (ow, oh) {
                        rgba = crate::shot::resize_rgba(&rgba, w, h, ow, oh).2;
                    }
                    for px in rgba.chunks_exact_mut(4) {
                        px.swap(0, 2);
                    }
                    let nv = obsr_core::color::to_nv12(obsr_core::VideoFormat::Bgra, ow, oh, &[rgba]);
                    let ls = [ow, ow.div_ceil(2) * 2];
                    vc.write(&nv, &ls, now_ns());
                }
            }
            // studio mode: render the preview scene into the (already
            // converted) canvas and read it back separately
            if shared.studio_mode.load(Ordering::Relaxed) {
                let mut pf = Vec::new();
                {
                    let mut c = shared.collection.lock();
                    let ps = c.current_scene.clone();
                    flatten(
                        &mut c,
                        &ps,
                        Affine2::IDENTITY,
                        1.0,
                        &sizes,
                        canvas,
                        0,
                        &mut pf,
                    );
                }
                let items = to_items(&pf, &frames, &image_frames, None, &aux_tex, &slide_fx);
                comp.render_scene(&items)?;
                drop(items);
                let (w, h, rgba) = comp.preview(960)?;
                *shared.studio_preview.lock() = PreviewFrame {
                    width: w,
                    height: h,
                    rgba,
                    serial: preview_serial,
                };
            }
            // multiview: one scene thumbnail per preview tick
            if shared.multiview_on.load(Ordering::Relaxed) {
                let mut pf = Vec::new();
                let scene = {
                    let mut c = shared.collection.lock();
                    let order = multiview_scenes(&c);
                    if order.is_empty() {
                        None
                    } else {
                        mv_index = (mv_index + 1) % order.len();
                        let s = order[mv_index].clone();
                        flatten(
                            &mut c,
                            &s,
                            Affine2::IDENTITY,
                            1.0,
                            &sizes,
                            canvas,
                            0,
                            &mut pf,
                        );
                        Some(s)
                    }
                };
                if let Some(s) = scene {
                    let items = to_items(&pf, &frames, &image_frames, None, &aux_tex, &slide_fx);
                    comp.render_scene(&items)?;
                    drop(items);
                    let (w, h, rgba) = comp.thumbnail(320)?;
                    let mut mv = shared.multiview.lock();
                    let order = multiview_scenes(&shared.collection.lock());
                    mv.retain(|k, _| order.contains(k));
                    mv.insert(
                        s,
                        PreviewFrame {
                            width: w,
                            height: h,
                            rgba,
                            serial: preview_serial,
                        },
                    );
                }
            } else if !shared.multiview.lock().is_empty() {
                shared.multiview.lock().clear(); // MEMORY: free thumbnails when closed
            }
        }

        // ---- stats
        frame_count += 1;
        let render_ms = (now_ns() - t0) as f64 / 1e6;
        let el = now_ns() - fps_t0;
        if el >= 1_000_000_000 {
            let mut st = shared.stats.lock();
            st.fps = frame_count as f64 * 1e9 / el as f64;
            st.render_ms = render_ms;
            st.skipped_frames = video.skipped_frames();
            st.total_frames = video.total_frames();
            st.core_bytes = video.allocated_bytes()
                + shared
                    .mixer
                    .lock()
                    .as_ref()
                    .map(|m| m.allocated_bytes())
                    .unwrap_or(0);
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
            let (code, err) = shared
                .outputs
                .lock()
                .get(&k)
                .map(|o| o.out.stop_reason())
                .unwrap_or((obsr_core::StopCode::Error, String::new()));
            log::warn!("{k:?} stopped: {code:?} {err}");
            stop_output(shared, k);
            if k == OutputKind::Streaming {
                stream_failed(shared, code, err);
            } else {
                shared.stopped.lock().push((k, code, err));
            }
        }
    }
    *shared.video.lock() = None;
    Ok(())
}

// ------------------------------------------------------------------ audio

/// Image cache key: a path, or "path\u{1}WxH" for a slide show box.
fn load_image_key(
    dev: &crate::d3d::Device,
    key: &std::path::Path,
) -> windows::core::Result<Vec<crate::image::AnimFrame>> {
    let k = key.to_string_lossy();
    if let Some(p) = k.strip_suffix("\u{2}lin") {
        return crate::image::load_anim_linear(dev, std::path::Path::new(p));
    }
    if let Some((p, sz)) = k.rsplit_once('\u{1}') {
        if let Some((w, h)) = sz.split_once('x') {
            if let (Ok(w), Ok(h)) = (w.parse(), h.parse()) {
                return crate::image::load_anim_boxed(dev, std::path::Path::new(p), w, h);
            }
        }
    }
    crate::image::load_anim(dev, key)
}

/// Slide show hotkeys queued on the source's control block.
pub const HK_PLAY_PAUSE: u8 = 101;
pub const HK_RESTART: u8 = 102;
pub const HK_STOP: u8 = 103;
pub const HK_NEXT: u8 = 104;
pub const HK_PREVIOUS: u8 = 105;

/// Sources visible in the program scene (recursing into nested scenes), and
/// in the scene a running transition comes from.
fn active_video_sources(c: &SceneCollection, from: Option<&str>) -> Vec<String> {
    fn walk(c: &SceneCollection, scene: &str, depth: u32, out: &mut Vec<String>) {
        if depth > 8 {
            return;
        }
        let Some(sc) = c.scene(scene) else { return };
        for it in sc.items.iter().filter(|i| i.visible) {
            out.push(it.source.clone());
            walk(c, &it.source, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    walk(c, &c.current_program_scene, 0, &mut out);
    if let Some(f) = from {
        walk(c, f, 0, &mut out);
    }
    out
}

/// obs_source_showing: in the program or the (studio) preview scene.
fn showing_video_sources(c: &SceneCollection, from: Option<&str>) -> Vec<String> {
    let mut out = active_video_sources(c, from);
    fn walk(c: &SceneCollection, scene: &str, depth: u32, out: &mut Vec<String>) {
        if depth > 8 {
            return;
        }
        let Some(sc) = c.scene(scene) else { return };
        for it in sc.items.iter().filter(|i| i.visible) {
            out.push(it.source.clone());
            walk(c, &it.source, depth + 1, out);
        }
    }
    walk(c, &c.current_scene, 0, &mut out);
    out
}

fn walk_audio(c: &SceneCollection, scene: &str, depth: u32, out: &mut Vec<obsr_core::Source>) {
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
            SourceKind::Scene | SourceKind::Group => walk_audio(c, &s.name, depth + 1, out),
            _ if s.has_audio() && !out.iter().any(|o| o.name == s.name) => out.push(s.clone()),
            _ => {}
        }
    }
}

/// Audio sources that should be captured now: global devices always, scene
/// sources when they are in the program scene (OBS: "active" sources).
fn active_audio_sources(c: &SceneCollection, from: Option<&str>) -> Vec<obsr_core::Source> {
    let mut out: Vec<obsr_core::Source> = c.global_audio.iter().map(|(_, s)| s.clone()).collect();
    walk_audio(c, &c.current_program_scene, 0, &mut out);
    if let Some(f) = from {
        walk_audio(c, f, 0, &mut out);
    }
    out
}

/// A running transition as the audio thread sees it: which sources belong to
/// the old and the new scene.
struct AudioTransition {
    id: u64,
    from: std::collections::HashSet<String>,
    to: std::collections::HashSet<String>,
    from_scene: String,
    start: u64,
    duration: u64,
    point: f32,
    kind: obsr_core::transition::TransitionKind,
    /// the video side is done (T-bar released, or finished)
    over: bool,
}

const STINGER_AUDIO: &str = "\u{1}stinger";

/// Endpoint for a video capture device's audio (cached; enumeration is slow).
fn dshow_endpoint(s: &obsr_core::Source) -> Option<String> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Mutex<HashMap<String, (std::time::Instant, Option<String>)>>> =
        OnceLock::new();
    let name = crate::ffmpeg_in::dshow_audio_name(&s.settings)?;
    let c = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((t, v)) = c.lock().get(&name) {
        if t.elapsed().as_secs() < 10 {
            return v.clone();
        }
    }
    let v = crate::wasapi::endpoint_for_dshow_name(&name);
    c.lock()
        .insert(name, (std::time::Instant::now(), v.clone()));
    v
}

fn audio_thread(shared: &Arc<Shared>) {
    crate::wasapi::com_init();
    let p = shared.profile.lock().clone();
    let mut mixer = AudioMixer::new(p.sample_rate, p.channels);
    // the mix runs `buffering_ns` behind real time; it grows when a source
    // delivers late (obs-audio.c adaptive buffering)
    let t0 = now_ns().saturating_sub(mixer.buffering_ns());
    mixer.set_start_time(t0);
    *shared.mixer.lock() = Some(mixer);
    let tick = shared.mixer.lock().as_ref().unwrap().tick_duration_ns();
    let mut tick_end = t0 + tick;
    let mut caps: HashMap<String, (String, WasapiCapture)> = HashMap::new();
    let mut sync_counter = 0u32;
    let rate = p.sample_rate;
    // started on first monitored source, dropped when none (MEMORY)
    let mut monitor: Option<(String, crate::wasapi::WasapiMonitor)> = None;
    let mut ff_audio: HashMap<String, (String, Box<dyn Send>)> = HashMap::new();
    let mut at: Option<AudioTransition> = None;
    let mut stinger_audio: Option<(crate::ffmpeg_in::FfmpegAudioIn, bool)> = None;

    while !shared.stop.load(Ordering::Relaxed) {
        let buffering = shared
            .mixer
            .lock()
            .as_ref()
            .map(|m| m.buffering_ns())
            .unwrap_or(0);
        sleep_until_ns(tick_end + buffering);
        tick_end += tick;

        // every ~100 ms: sync capture set and per-source volume/mute/mixers
        // scene transition: mix the audio of both scenes (obs-source-transition.c)
        {
            let next_ts = shared.mixer.lock().as_ref().map(|m| m.next_ts()).unwrap_or(0);
            let c = shared.collection.lock();
            let tr = shared.transition.lock();
            match tr.as_ref() {
                Some(t) if at.as_ref().map(|a| a.id != t.id).unwrap_or(true) => {
                    let names = |scene: &str| {
                        let mut v = Vec::new();
                        walk_audio(&c, scene, 0, &mut v);
                        v.into_iter().map(|s: obsr_core::Source| s.name).collect()
                    };
                    stinger_audio = None;
                    if let obsr_core::transition::TransitionKind::Stinger(s) = &t.kind {
                        if crate::ffmpeg_in::probe(&s.path).has_audio {
                            let sh = shared.clone();
                            stinger_audio = crate::ffmpeg_in::FfmpegAudioIn::start(
                                &find_ffmpeg(),
                                &["-re".to_string(), "-i".to_string(), s.path.clone()],
                                rate,
                                p.channels,
                                Box::new(move |ts, planes| {
                                    if let Some(src) = sh.mixer.lock().as_mut().and_then(|m| m.source_mut(STINGER_AUDIO)) {
                                        src.push(rate, ts, planes);
                                    }
                                }),
                            )
                            .ok()
                            .map(|a| (a, s.monitoring));
                        }
                    }
                    at = Some(AudioTransition {
                        id: t.id,
                        from: names(&t.from),
                        to: names(&t.to),
                        from_scene: t.from.clone(),
                        start: t.start,
                        duration: t.duration,
                        point: t.point,
                        kind: t.kind.clone(),
                        over: false,
                    });
                    sync_counter = 0; // start the new scene's captures now
                }
                Some(t) => {
                    if let Some(a) = at.as_mut() {
                        a.start = t.start;
                        a.duration = t.duration;
                    }
                }
                None => {
                    if let Some(a) = at.as_mut() {
                        a.over = true;
                    }
                }
            }
            let manual = *shared.tbar.lock();
            // the mix lags behind the picture by the audio buffering
            if at.as_ref().is_some_and(|a| {
                a.over && (next_ts >= a.start + a.duration || a.kind.is_instant() || c.current_program_scene == a.from_scene)
            }) {
                at = None;
                stinger_audio = None;
                sync_counter = 0;
            }
            if let Some(m) = shared.mixer.lock().as_mut() {
                let tick = m.tick_duration_ns();
                for s in &mut m.sources {
                    s.fade = match &at {
                        Some(a) => {
                            let g = |ts: u64| {
                                let t = match manual {
                                    Some(v) => v,
                                    None => (ts.saturating_sub(a.start) as f64 / a.duration.max(1) as f64) as f32,
                                };
                                let (ga, gb) = a.kind.audio_mix(t, a.point);
                                // in both scenes: untouched (audio_is_duplicated)
                                match (a.from.contains(&s.name), a.to.contains(&s.name)) {
                                    (true, false) => ga,
                                    (false, true) => gb,
                                    _ => 1.0,
                                }
                            };
                            (g(next_ts), g(next_ts + tick))
                        }
                        None => (1.0, 1.0),
                    };
                }
            }
        }

        sync_counter += 1;
        if sync_counter % 5 == 1 {
            let from = at.as_ref().map(|a| a.from_scene.clone());
            let wanted = active_audio_sources(&shared.collection.lock(), from.as_deref());
            caps.retain(|name, _| wanted.iter().any(|s| &s.name == name));
            // media source / capture device audio through ffmpeg
            let ff_wanted: Vec<(String, Vec<String>)> = wanted
                .iter()
                .filter_map(|s| {
                    match s.id.as_str() {
                        "ffmpeg_source" | "vlc_source" => crate::ffmpeg_in::input_args(&s.id, &s.settings),
                        // in-process through WASAPI when the endpoint is found
                        "dshow_input" if dshow_endpoint(s).is_none() => {
                            crate::ffmpeg_in::dshow_audio_args(&s.settings)
                        }
                        _ => None,
                    }
                    .map(|a| (s.name.clone(), a))
                })
                .collect();
            ff_audio.retain(|k, (key, _)| {
                ff_wanted
                    .iter()
                    .any(|(n, a)| n == k && &a.join("\u{1}") == key)
            });
            for (name, args) in &ff_wanted {
                if ff_audio.contains_key(name) {
                    continue;
                }
                // local media files: in-process Media Foundation decode
                let mf = wanted
                    .iter()
                    .find(|s| &s.name == name && s.id == "ffmpeg_source")
                    .and_then(|s| crate::mf_media::media_args(&s.settings));
                if let Some((path, looping, speed)) = mf {
                    let sh = shared.clone();
                    let n3 = name.clone();
                    match crate::mf_media::MfMediaAudio::start(
                        &path,
                        looping,
                        speed,
                        rate,
                        p.channels,
                        shared.media_ctl(name),
                        Box::new(move |r, ts, planes| {
                            if let Some(m) = sh.mixer.lock().as_mut() {
                                if let Some(src) = m.source_mut(&n3) {
                                    src.push(r, ts, planes);
                                }
                            }
                        }),
                    ) {
                        Ok(a) => {
                            ff_audio.insert(name.clone(), (args.join("\u{1}"), Box::new(a)));
                            continue;
                        }
                        Err(e) => log::info!("media {name}: MF audio ({e}), using ffmpeg"),
                    }
                }
                let sh = shared.clone();
                let n2 = name.clone();
                if let Ok(a) = crate::ffmpeg_in::FfmpegAudioIn::start(
                    &find_ffmpeg(),
                    args,
                    rate,
                    p.channels,
                    Box::new(move |ts, planes| {
                        if let Some(m) = sh.mixer.lock().as_mut() {
                            if let Some(src) = m.source_mut(&n2) {
                                src.push(rate, ts, planes);
                            }
                        }
                    }),
                ) {
                    ff_audio.insert(name.clone(), (args.join("\u{1}"), Box::new(a)));
                }
            }
            // stopping a capture waits for its thread, which may want the mixer:
            // replaced ones are dropped after the guard
            let mut replaced = Vec::new();
            let mut mguard = shared.mixer.lock();
            let m = mguard.as_mut().unwrap();
            m.sources.retain(|s| {
                wanted.iter().any(|w| w.name == s.name) || (s.name == STINGER_AUDIO && stinger_audio.is_some())
            });
            if let Some((_, monitored)) = &stinger_audio {
                if m.source_mut(STINGER_AUDIO).is_none() {
                    m.sources.push(SourceAudio::new(STINGER_AUDIO, p.channels));
                }
                m.source_mut(STINGER_AUDIO).unwrap().monitoring = if *monitored { 2 } else { 0 };
            }
            // a desktop capture of the monitoring device already picks up the
            // monitored sources (should_silence_monitored_source)
            let mon_dev = shared.profile.lock().monitoring_device.clone();
            let mon_dev = if mon_dev.is_empty() { "default".to_string() } else { mon_dev };
            let dup: u32 = wanted
                .iter()
                .filter(|s| s.id == "wasapi_output_capture" && !s.muted && s.volume.abs() > 0.0001)
                .filter(|s| s.setting_str("device_id").unwrap_or("default") == mon_dev)
                .fold(0, |a, s| a | s.mixers);
            for s in &wanted {
                let browser = s.id == "browser_source";
                if browser && !s.setting_bool("reroute_audio").unwrap_or(false) {
                    continue;
                }
                let process = s.id == "wasapi_process_output_capture" || browser;
                let dshow = if s.id == "dshow_input" {
                    dshow_endpoint(s)
                } else {
                    None
                };
                let device = if process {
                    s.setting_str("window").unwrap_or("").to_string()
                } else if let Some(ep) = &dshow {
                    ep.clone()
                } else {
                    s.setting_str("device_id").unwrap_or("default").to_string()
                };
                let loopback = s.id != "wasapi_input_capture" && dshow.is_none();
                let key = format!("{}|{}", s.id, device);
                if (s.id.starts_with("wasapi_") || browser || dshow.is_some())
                    && caps.get(&s.name).map(|(k, _)| k != &key).unwrap_or(true)
                {
                    let sh = shared.clone();
                    let name = s.name.clone();
                    let mut resampler: Option<Resampler> = None;
                    let mut buf = Vec::new();
                    let sink: crate::wasapi::AudioSink = Box::new(move |ts, dev_rate, planes| {
                        let r = resampler
                            .get_or_insert_with(|| Resampler::new(dev_rate, rate, planes.len()));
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
                    });
                    let cap = if browser {
                        let (sh2, n2) = (shared.clone(), s.name.clone());
                        WasapiCapture::start_process(
                            Box::new(move || sh2.browser_pids.lock().get(&n2).copied()),
                            sink,
                        )
                    } else if process {
                        let win = device.clone();
                        WasapiCapture::start_process(
                            Box::new(move || {
                                let w = capture::find_window(&win)?;
                                let mut pid = 0u32;
                                unsafe {
                                    windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                                        windows::Win32::Foundation::HWND(w.hwnd as _),
                                        Some(&mut pid),
                                    )
                                };
                                (pid != 0).then_some(pid)
                            }),
                            sink,
                        )
                    } else {
                        WasapiCapture::start(device, loopback, sink)
                    };
                    replaced.extend(caps.insert(s.name.clone(), (key, cap)));
                }
                if m.source_mut(&s.name).is_none() {
                    m.sources.push(SourceAudio::new(s.name.clone(), p.channels));
                }
                let a = m.source_mut(&s.name).unwrap();
                a.volume = s.volume;
                a.muted = s.muted;
                a.mixers = s.mixers;
                a.balance = s.balance;
                a.force_mono = s.extra.get("flags").and_then(|v| v.as_i64()).unwrap_or(0) & 2 != 0;
                a.sync_offset = s.sync;
                a.filters.sync(rate, &s.filters);
                a.monitoring = s.monitoring_type;
                a.silenced = if s.monitoring_type != 0 && s.id != "wasapi_output_capture" { dup } else { 0 };
                a.push
                    .configure(&obsr_core::hotkey::PushToState::from_source_json(&s.extra));
            }
        }

        // mix one tick and feed outputs
        let mut levels = HashMap::new();
        let mut meters = HashMap::new();
        let outs: Vec<Arc<FfmpegOutput>> = shared.outputs.lock().values().map(|o| o.out.clone()).collect();
        let mut mixed: [Option<Vec<f32>>; obsr_core::audio::MAX_AUDIO_MIXES] = Default::default();
        let mut monitored = None;
        {
            let mut mguard = shared.mixer.lock();
            let m = mguard.as_mut().unwrap();
            // mix every track some output encodes (MEMORY: others stay freed)
            let want: u32 = outs.iter().flat_map(|o| o.tracks.iter()).fold(0, |a, &t| a | 1 << t);
            for t in 0..obsr_core::audio::MAX_AUDIO_MIXES {
                m.set_track_active(t, want & (1 << t) != 0);
            }
            let mix = m.tick();
            if want != 0 {
                mixed = mix.tracks.map(|t| t.map(|t| t.to_vec()));
            }
            for s in &m.sources {
                meters.insert(s.name.clone(), s.levels.clone());
                let mut l = s.levels.peak_db.clone();
                if s.muted {
                    l.fill(f32::NEG_INFINITY);
                }
                levels.insert(s.name.clone(), l);
            }
            if let Some(mix) = m.monitor_mix() {
                monitored = Some(mix.to_vec());
            }
        }
        // the writes can block until the encoder has caught up, so they
        // happen without the mixer lock
        let tracks = std::array::from_fn(|i| mixed[i].as_deref());
        for o in &outs {
            o.write_mix(&tracks);
        }
        match monitored {
            Some(mix) => {
                let dev = shared.profile.lock().monitoring_device.clone();
                if monitor.as_ref().is_some_and(|(d, _)| *d != dev) {
                    monitor = None;
                }
                let (_, mon) = monitor.get_or_insert_with(|| (dev.clone(), crate::wasapi::WasapiMonitor::start(dev.clone())));
                let planes: Vec<&[f32]> = mix.chunks(obsr_core::audio::AUDIO_OUTPUT_FRAMES).collect();
                mon.push(rate, &planes);
            }
            None => monitor = None,
        }
        *shared.levels.lock() = levels;
        *shared.meters.lock() = meters;
    }
    let _ = mul_to_db(1.0);
}

// ---------------------------------------------------------------- hotkeys

const SEP: char = '\u{1}';

/// Collect every binding from the collection (per-source "hotkeys") and the
/// profile ([Hotkeys] in basic.ini), like obs_hotkeys_load / OBSBasic::LoadHotkey.
fn collect_bindings(shared: &Shared) -> Vec<(String, Vec<obsr_core::hotkey::KeyCombo>)> {
    use obsr_core::hotkey::parse_bindings;
    let mut out = Vec::new();
    for (name, json) in &shared.profile.lock().hotkeys {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(json) {
            let b = parse_bindings(v.get("bindings"));
            if !b.is_empty() {
                out.push((name.clone(), b));
            }
        }
    }
    for (id, b) in shared.script_hotkeys.lock().iter() {
        if !b.is_empty() {
            out.push((format!("\u{2}script{SEP}{id}"), b.clone()));
        }
    }
    let c = shared.collection.lock();
    let all = c
        .sources
        .iter()
        .chain(c.global_audio.iter().map(|(_, s)| s));
    for src in all {
        let Some(h) = src.extra.get("hotkeys").and_then(|v| v.as_object()) else {
            continue;
        };
        for (hk, v) in h {
            let b = parse_bindings(Some(v));
            if !b.is_empty() {
                out.push((format!("{}{SEP}{}", src.name, hk), b));
            }
        }
    }
    out
}

fn hotkey_thread(shared: &Arc<Shared>) {
    use obsr_core::hotkey::HotkeyManager;
    let mut mgr = HotkeyManager::new();
    let mut last_sig = String::new();
    let mut bindings: Vec<(String, Vec<obsr_core::hotkey::KeyCombo>)> = Vec::new();
    let mut n = 0u32;
    while !shared.stop.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(25));
        n += 1;
        if n % 40 == 1 {
            let b = collect_bindings(shared);
            let sig = format!("{b:?}");
            if sig != last_sig {
                mgr.clear();
                for (a, combos) in &b {
                    mgr.set(a, combos);
                }
                last_sig = sig;
            }
            bindings = b;
        }
        let mut evs = mgr.poll(&crate::hotkeys::AsyncKeys);
        if !crate::hotkeys::hotkeys_allowed() {
            evs.retain(|e| !e.pressed); // releases still pass (push-to-talk)
        }
        // TriggerHotkeyByKeySequence: obs_hotkey_inject_event press + release
        for combo in std::mem::take(&mut *shared.injected_keys.lock()) {
            for (a, combos) in &bindings {
                if combos.contains(&combo) {
                    for pressed in [true, false] {
                        evs.push(obsr_core::hotkey::HotkeyEvent {
                            action: a.clone(),
                            pressed,
                        });
                    }
                }
            }
        }
        for ev in evs {
            let now = now_ns();
            match ev.action.split_once(SEP) {
                Some(("\u{2}script", id)) => {
                    if ev.pressed {
                        shared.script_hotkey_hits.lock().push(id.to_string());
                    }
                }
                Some((src, hk)) => match hk {
                    "libobs.push-to-talk" | "libobs.push-to-mute" => {
                        if let Some(m) = shared.mixer.lock().as_mut() {
                            if let Some(a) = m.source_mut(src) {
                                if hk == "libobs.push-to-talk" {
                                    a.push.set_push_to_talk_pressed(ev.pressed, now);
                                } else {
                                    a.push.set_push_to_mute_pressed(ev.pressed, now);
                                }
                            }
                        }
                    }
                    "MediaSource.Restart"
                    | "MediaSource.Play"
                    | "MediaSource.Pause"
                    | "MediaSource.Stop"
                        if ev.pressed =>
                    {
                        let ctl = shared.media_ctl(src);
                        match hk {
                            "MediaSource.Restart" => ctl.restart(),
                            "MediaSource.Play" => ctl.play_pause(false),
                            "MediaSource.Pause" => ctl.play_pause(true),
                            _ => ctl.stop(),
                        }
                    }
                    "SlideShow.PlayPause"
                    | "SlideShow.Restart"
                    | "SlideShow.Stop"
                    | "SlideShow.NextSlide"
                    | "SlideShow.PreviousSlide"
                        if ev.pressed =>
                    {
                        if let Some(ctl) = shared.media(src) {
                            ctl.cmds.lock().push(match hk {
                                "SlideShow.PlayPause" => HK_PLAY_PAUSE,
                                "SlideShow.Restart" => HK_RESTART,
                                "SlideShow.Stop" => HK_STOP,
                                "SlideShow.NextSlide" => HK_NEXT,
                                _ => HK_PREVIOUS,
                            });
                        }
                    }
                    // game_capture "Capture foreground window with hotkey"
                    "hotkey_start" | "hotkey_stop" if ev.pressed => {
                        let fg = (hk == "hotkey_start")
                            .then(crate::capture::foreground_window)
                            .flatten();
                        let mut c = shared.collection.lock();
                        if let Some(s) = c.source_mut(src) {
                            match fg {
                                Some(w) => {
                                    s.settings.insert("hotkey_window".into(), w.obs_id().into());
                                }
                                None => {
                                    s.settings.remove("hotkey_window");
                                }
                            }
                        }
                    }
                    "libobs.mute" | "libobs.unmute" if ev.pressed => {
                        let mut c = shared.collection.lock();
                        let muted = hk == "libobs.mute";
                        if let Some(s) = c.source_mut(src) {
                            s.muted = muted;
                        } else if let Some((_, s)) =
                            c.global_audio.iter_mut().find(|(_, s)| s.name == src)
                        {
                            s.muted = muted;
                        }
                    }
                    // obs_source_set_monitoring_enabled: on = monitor and output
                    "libobs.monitor-on" | "libobs.monitor-off" if ev.pressed => {
                        let mut c = shared.collection.lock();
                        let on = hk == "libobs.monitor-on";
                        let s = match c.source_mut(src) {
                            Some(s) => Some(s),
                            None => c
                                .global_audio
                                .iter_mut()
                                .find(|(_, s)| s.name == src)
                                .map(|(_, s)| s),
                        };
                        if let Some(s) = s {
                            if on && s.monitoring_type == 0 {
                                s.monitoring_type = 2;
                            } else if !on && s.monitoring_type != 0 {
                                s.monitoring_type = 0;
                            }
                        }
                    }
                    _ if ev.pressed
                        && (hk.starts_with("libobs.show_scene_item.")
                            || hk.starts_with("libobs.hide_scene_item.")) =>
                    {
                        let show = hk.starts_with("libobs.show_");
                        if let Some(id) = hk.rsplit('.').next().and_then(|x| x.parse::<i64>().ok()) {
                            let mut c = shared.collection.lock();
                            if let Some(it) = c.scene_mut(src).and_then(|s| s.item_mut(id)) {
                                it.visible = show;
                            }
                        }
                    }
                    "OBSBasic.SelectScene" if ev.pressed => shared
                        .hotkey_events
                        .lock()
                        .push(format!("OBSBasic.SelectScene:{src}")),
                    _ if ev.pressed => shared.hotkey_events.lock().push(format!("{hk}:{src}")),
                    _ => {}
                },
                None if ev.pressed => shared.hotkey_events.lock().push(ev.action),
                None => {}
            }
        }
    }
}

/// Working set of this process in bytes (what Task Manager shows as memory).
/// os_get_sys_total_size
pub fn total_memory_bytes() -> u64 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    match unsafe { GlobalMemoryStatusEx(&mut m) } {
        Ok(()) => m.ullTotalPhys,
        Err(_) => 0,
    }
}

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

/// Total CPU time (user + kernel) of this process in 100 ns units.
pub fn process_cpu_time() -> u64 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let (mut a, mut b, mut k, mut u) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe {
        if GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u).is_ok() {
            let f = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
            f(k) + f(u)
        } else {
            0
        }
    }
}

/// Free bytes on the volume holding `path`.
pub fn disk_free_bytes(path: &std::path::Path) -> Option<u64> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut free = 0u64;
    unsafe {
        GetDiskFreeSpaceExW(
            &HSTRING::from(path.as_os_str()),
            Some(&mut free),
            None,
            None,
        )
        .ok()?;
    }
    Some(free)
}

#[cfg(test)]
mod item_anim_tests {
    use super::*;

    #[test]
    fn like_obs_transitions() {
        let left = (1.0, 0.0);
        // slides in from the right, leaves to the left
        let a = Anim::at(ItemTrans::Slide(left), true, 0.5);
        assert_eq!((a.cut, a.shift), ([0.0, 0.0, 0.5, 0.0], (0.5, 0.0)));
        let a = Anim::at(ItemTrans::Slide(left), false, 0.5);
        assert_eq!((a.cut, a.shift), ([0.5, 0.0, 0.0, 0.0], (0.0, 0.0)));
        // a swipe uncovers it from the right; "swipe in" covers from there
        let a = Anim::at(ItemTrans::Swipe(left, false), true, 0.5);
        assert_eq!((a.cut, a.shift), ([0.5, 0.0, 0.0, 0.0], (0.5, 0.0)));
        let a = Anim::at(ItemTrans::Swipe(left, true), false, 0.5);
        assert_eq!((a.cut, a.shift), ([0.0, 0.0, 0.5, 0.0], (0.0, 0.0)));
        // only the color at the switch point
        let a = Anim::at(ItemTrans::Color(0, 0.5), true, 0.25);
        assert_eq!((a.opacity, a.color), (0.0, Some((0, 0.5))));
        assert_eq!(Anim::at(ItemTrans::Cut, false, 0.1), Anim::still(false));
    }
}
