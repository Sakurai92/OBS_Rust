//! Enhanced Broadcasting start-up (BasicOutputHandler::SetupMultitrackVideo
//! and MultitrackVideoOutput::PrepareStreaming): ask the service for the
//! track layout, then hand the tracks to the in-process encoder.

use std::sync::atomic::{AtomicBool, Ordering};
use crate::ffmpeg_out::MultitrackVideo;
use obsr_core::golive::{self, Status};
use obsr_core::profile::Profile;

/// What the stream output needs: RTMP URL (server/key), video tracks
/// (track 0 first) and the audio bitrate.
pub struct Prepared {
    pub url: String,
    pub tracks: Vec<MultitrackVideo>,
    pub audio_kbps: Option<u32>,
}

/// system-info-windows.cpp (subset): CPU, memory, OS and DXGI adapters.
pub fn system_info() -> golive::SystemInfo {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let logical = std::thread::available_parallelism().map(|n| n.get() as i32).unwrap_or(1);
    let mut info = golive::SystemInfo {
        cpu_physical: logical,
        cpu_logical: logical,
        os_name: "Windows".into(),
        bits: if cfg!(target_pointer_width = "64") { 64 } else { 32 },
        arm: cfg!(target_arch = "aarch64"),
        ..Default::default()
    };
    unsafe {
        let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if GlobalMemoryStatusEx(&mut m).is_ok() {
            info.mem_total = m.ullTotalPhys;
            info.mem_free = m.ullAvailPhys;
        }
        if let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() {
            let mut i = 0;
            while let Ok(a) = f.EnumAdapters1(i) {
                i += 1;
                let Ok(d) = a.GetDesc1() else { continue };
                // skip the software rasterizer (DXGI_ADAPTER_FLAG_SOFTWARE)
                if d.Flags & 2 != 0 {
                    continue;
                }
                let n = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
                info.gpus.push((
                    String::from_utf16_lossy(&d.Description[..n]),
                    d.VendorId,
                    d.DeviceId,
                    d.DedicatedVideoMemory as u64,
                    d.SharedSystemMemory as u64,
                    None,
                ));
            }
        }
    }
    if let Some(v) = os_version() {
        info.os_version = format!("{}.{}", v.0, v.1);
        info.os_build = v.2 as i32;
        info.os_release = v.2.to_string();
    }
    info
}

fn os_version() -> Option<(u32, u32, u32)> {
    use windows::Win32::System::Registry::*;
    use windows::core::w;
    unsafe {
        let mut k = HKEY::default();
        RegOpenKeyExW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"), 0, KEY_READ, &mut k).ok().ok()?;
        let dw = |name: windows::core::PCWSTR| {
            let mut v = 0u32;
            let mut n = 4u32;
            RegQueryValueExW(k, name, None, None, Some(&mut v as *mut u32 as *mut u8), Some(&mut n)).ok().map(|_| v)
        };
        let major = dw(w!("CurrentMajorVersionNumber")).unwrap_or(10);
        let minor = dw(w!("CurrentMinorVersionNumber")).unwrap_or(0);
        let mut buf = [0u16; 32];
        let mut n = (buf.len() * 2) as u32;
        let build = RegQueryValueExW(k, w!("CurrentBuildNumber"), None, None, Some(buf.as_mut_ptr() as *mut u8), Some(&mut n))
            .ok()
            .ok()
            .and_then(|_| {
                let s = String::from_utf16_lossy(&buf[..(n as usize / 2)]);
                s.trim_end_matches('\0').trim().parse().ok()
            })
            .unwrap_or(0);
        let _ = RegCloseKey(k);
        Some((major, minor, build))
    }
}

fn post(url: &str, body: &str) -> Result<String, String> {
    let rest = url.strip_prefix("https://").ok_or("設定 URL は https である必要があります")?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (status, data) = obsr_core::updater::https_request(
        "POST",
        host,
        path,
        &[("Content-Type", "application/json")],
        body.as_bytes(),
    )
    .map_err(|e| format!("設定の取得に失敗しました ({url}): {e}"))?;
    if !(200..300).contains(&status) {
        return Err(format!("設定の取得に失敗しました ({url}): HTTP {status}"));
    }
    String::from_utf8(data).map_err(|e| e.to_string())
}

fn strip_html(s: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            c if !tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// None when Enhanced Broadcasting is off or not offered for the service.
/// The user chose to stream without multitrack video this time.
pub static SKIP_ONCE: AtomicBool = AtomicBool::new(false);
/// The user accepted the service's warning.
pub static ACCEPT_WARNING: AtomicBool = AtomicBool::new(false);

pub fn prepare(p: &Profile) -> Result<Option<Prepared>, String> {
    if SKIP_ONCE.swap(false, Ordering::Relaxed) {
        return Ok(None);
    }
    prepare_inner(p, ACCEPT_WARNING.swap(false, Ordering::Relaxed)).map_err(|e| {
        // the frontend offers to go on
        if e.starts_with('\u{1}') { e } else { format!("\u{1}multitrack:{e}") }
    })
}

fn prepare_inner(p: &Profile, accept: bool) -> Result<Option<Prepared>, String> {
    let m = &p.multitrack;
    if !m.enabled || p.stream_service_type == "whip_custom" || p.stream_server.starts_with("srt") {
        return Ok(None);
    }
    let custom = p.stream_service_type == "rtmp_custom";
    let (cfg, name) = if custom {
        // custom RTMP: only with "Enable config override"
        if !m.override_enabled || m.override_json.trim().is_empty() {
            return Ok(None);
        }
        let c = golive::parse_config(&m.override_json).map_err(|_| "カスタム設定が無効です".to_string())?;
        (c, "マルチトラックビデオ".to_string())
    } else {
        let Some(svc) = obsr_core::services::find(&p.stream_service_name) else {
            return Ok(None);
        };
        let Some(url) = svc.multitrack_url.clone() else {
            return Ok(None);
        };
        let name = svc.multitrack_name.clone().unwrap_or_else(|| "マルチトラックビデオ".into());
        let input = golive::PostInput {
            stream_key: &p.stream_key,
            version: "32.0.0",
            codecs: &["h264"],
            max_aggregate_bitrate: (!m.bitrate_auto).then_some(m.bitrate as u64),
            max_video_tracks: (!m.tracks_auto).then_some(m.tracks),
            vod_track: false,
            output: (p.output_width, p.output_height),
            base: (p.base_width, p.base_height),
            fps: (p.fps_num, p.fps_den.max(1)),
            sample_rate: p.sample_rate,
            channels: p.channels as u32,
        };
        let body = golive::post_data(&input, &system_info());
        log::info!("Go live POST data: {}", golive::censored(&body));
        let text = post(&url, &body.to_string())?;
        let c = golive::parse_config(&text).map_err(|e| {
            log::info!("Failed to parse go live config: {e}");
            format!("{name} の設定を読み込めませんでした。通常の配信を使用してください。")
        })?;
        log::info!("Enhanced broadcasting config_id: '{}'", c.config_id);
        (c, name)
    };
    // HandleGoLiveApiErrors
    match &cfg.status {
        Some(Status::Error(h)) => return Err(strip_html(h)),
        Some(Status::Warning(h)) if cfg.video.is_empty() => return Err(strip_html(h)),
        Some(Status::Warning(h)) if !accept => return Err(format!("\u{1}warning:{}", strip_html(h))),
        Some(Status::Warning(h)) => log::warn!("{name}: {}", strip_html(h)),
        _ => {}
    }
    if cfg.video.is_empty() {
        return Err(format!("{name}: 設定にビデオトラックがありません"));
    }
    // server "auto" / "auto_rtmps" = take the ingest from the config
    let server = p.stream_server.trim();
    let auto = server.starts_with("auto") || custom;
    let custom_url = (!auto).then_some(server);
    let use_rtmps = auto.then(|| server.contains("rtmps"));
    let (srv, key) = golive::ingest_target(&cfg, custom_url, &p.stream_key, if custom { None } else { use_rtmps })?;
    let url = format!("{}/{}", srv.trim_end_matches('/'), key);
    let canvas = (p.fps_num, p.fps_den.max(1));
    let tracks = cfg
        .video
        .iter()
        .take(golive::MAX_VIDEO_TRACKS as usize)
        .map(|t| MultitrackVideo {
            width: t.width.max(2) & !1,
            height: t.height.max(2) & !1,
            kbps: if t.bitrate_kbps > 0 { t.bitrate_kbps } else { p.video_bitrate_kbps },
            keyint_sec: t.keyint_sec.max(1),
            fps_div: t.fps.map(|f| golive::fps_divisor(canvas, f)).unwrap_or(1),
        })
        .collect();
    Ok(Some(Prepared {
        url,
        tracks,
        audio_kbps: cfg.audio.first().map(|a| a.bitrate_kbps),
    }))
}
