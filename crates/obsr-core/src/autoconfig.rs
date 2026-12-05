//! Auto-configuration wizard logic (port of the decision part of
//! UI/window-basic-auto-config-test.cpp). OBS measures the upload with a
//! bandwidth test; here the user enters the upload speed instead.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Usage {
    Streaming,
    Recording,
    VirtualCam,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FpsPref {
    /// "Either 60 or 30, but prefer 60 when possible"
    PreferHigh,
    /// "Either 60 or 30, but prefer high resolution"
    PreferRes,
    Fixed(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Recommendation {
    pub output: (u32, u32),
    pub fps: u32,
    pub video_kbps: u32,
    pub audio_kbps: u32,
}

/// Bitrate OBS' test considers enough for a resolution/fps (x264 veryfast,
/// AutoConfigTestPage::TestStreamEncoderThread table).
pub fn needed_kbps(w: u32, h: u32, fps: u32, hw: bool) -> u32 {
    let px = (w * h) as f64 * fps as f64;
    // ~0.045 bits/pixel (1080p60 ≈ 5600 kbps, OBS' usual 6000 recommendation);
    // hardware encoders get a little more
    let k = if hw { 0.048 } else { 0.045 };
    ((px * k / 1000.0) as u32).clamp(1000, 51000)
}

fn scaled(base: (u32, u32), target_h: u32) -> (u32, u32) {
    if base.1 <= target_h {
        return base;
    }
    let w = (base.0 as u64 * target_h as u64 / base.1 as u64) as u32 & !1;
    (w, target_h)
}

/// Pick output resolution, fps and bitrate.
/// `upload_kbps`: measured/entered upload; `max_service_kbps`: service limit.
pub fn recommend(
    usage: Usage,
    base: (u32, u32),
    fps: FpsPref,
    upload_kbps: Option<u32>,
    max_service_kbps: Option<u32>,
    hw: bool,
) -> Recommendation {
    let fps_list: Vec<u32> = match fps {
        FpsPref::Fixed(f) => vec![f],
        FpsPref::PreferHigh => vec![60, 30],
        FpsPref::PreferRes => vec![60, 30],
    };
    if usage != Usage::Streaming {
        let f = fps_list[0];
        let out = scaled(base, 1080.max(base.1.min(1440)));
        return Recommendation {
            output: out,
            fps: f,
            // recording: quality over size (OBS picks "High Quality" CQP/CRF)
            video_kbps: needed_kbps(out.0, out.1, f, hw) * 2,
            audio_kbps: 192,
        };
    }
    // OBS leaves ~25% headroom of the measured upload
    // (audio comes out of the upload; the service limit is for video only)
    let budget = upload_kbps
        .map(|u| (u * 3 / 4).saturating_sub(160))
        .unwrap_or(6000)
        .min(max_service_kbps.unwrap_or(u32::MAX))
        .max(500);
    let heights = [1080u32, 936, 864, 720, 540, 432, 360, 240];
    let mut candidates = Vec::new();
    for &h in &heights {
        let out = scaled(base, h);
        if out.1 != h && h != heights[0] && out.1 < h {
            continue;
        }
        for &f in &fps_list {
            candidates.push((out, f));
        }
    }
    // PreferHigh: try all resolutions at 60 before falling back to 30
    if fps == FpsPref::PreferHigh {
        candidates.sort_by_key(|(o, f)| (std::cmp::Reverse(*f), std::cmp::Reverse(o.1)));
    }
    candidates.dedup();
    for (out, f) in &candidates {
        if needed_kbps(out.0, out.1, *f, hw) <= budget {
            return Recommendation {
                output: *out,
                fps: *f,
                video_kbps: budget.min(needed_kbps(out.0, out.1, *f, hw).max(budget.min(6000))),
                audio_kbps: 160,
            };
        }
    }
    let (out, f) = candidates.last().copied().unwrap_or((base, 30));
    Recommendation {
        output: out,
        fps: f,
        video_kbps: budget,
        audio_kbps: 160,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_lower_settings_for_slow_upload() {
        let hw = recommend(
            Usage::Streaming,
            (1920, 1080),
            FpsPref::PreferHigh,
            Some(20000),
            Some(6000),
            true,
        );
        assert_eq!((hw.output, hw.fps), ((1920, 1080), 60));
        let fast = recommend(
            Usage::Streaming,
            (1920, 1080),
            FpsPref::PreferHigh,
            Some(20000),
            Some(6000),
            false,
        );
        assert_eq!(fast.output, (1920, 1080));
        assert_eq!(fast.fps, 60);
        assert!(fast.video_kbps <= 6000);
        let slow = recommend(
            Usage::Streaming,
            (1920, 1080),
            FpsPref::PreferHigh,
            Some(3000),
            None,
            false,
        );
        assert!(slow.output.1 < 1080);
        assert!(slow.video_kbps <= 2250);
        let res = recommend(
            Usage::Streaming,
            (1920, 1080),
            FpsPref::PreferRes,
            Some(5000),
            None,
            false,
        );
        assert!(res.output.1 >= slow.output.1);
        let rec = recommend(
            Usage::Recording,
            (2560, 1440),
            FpsPref::Fixed(30),
            None,
            None,
            true,
        );
        assert_eq!(rec.fps, 30);
        assert_eq!(rec.output, (2560, 1440));
    }
}
