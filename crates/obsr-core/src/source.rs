//! Sources and filters (port of the data model of libobs/obs-source.c).
//!
//! Source ids are the same strings OBS uses so that scene collections load
//! unchanged. Platform implementations (capture, encoders, ...) live in
//! `obsr-win` and are looked up by these ids.

use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Input,
    Filter,
    Transition,
    Scene,
    Group,
}

/// OBS_SOURCE_* output flags that matter to the core.
pub mod flags {
    pub const VIDEO: u32 = 1 << 0;
    pub const AUDIO: u32 = 1 << 1;
    pub const ASYNC: u32 = 1 << 2;
}

/// Known OBS source ids and what they produce. Unknown ids are kept as-is
/// (their settings round-trip) but render nothing until ported.
pub fn source_caps(id: &str) -> (SourceKind, u32) {
    use flags::*;
    match id {
        "scene" => (SourceKind::Scene, VIDEO | AUDIO),
        "group" => (SourceKind::Group, VIDEO | AUDIO),
        "monitor_capture" | "window_capture" | "game_capture" | "image_source" | "color_source"
        | "color_source_v2" | "color_source_v3" | "text_gdiplus" | "text_gdiplus_v2"
        | "text_gdiplus_v3" | "text_ft2_source" | "text_ft2_source_v2" | "slideshow"
        | "slideshow_v2" => (SourceKind::Input, VIDEO),
        "wasapi_input_capture" | "wasapi_output_capture" | "wasapi_process_output_capture" => {
            (SourceKind::Input, AUDIO)
        }
        "dshow_input" | "ffmpeg_source" | "vlc_source" | "browser_source" => {
            (SourceKind::Input, VIDEO | AUDIO | ASYNC)
        }
        "fade_transition"
        | "cut_transition"
        | "swipe_transition"
        | "slide_transition"
        | "fade_to_color_transition"
        | "wipe_transition"
        | "obs_stinger_transition"
        | "luma_wipe_transition" => (SourceKind::Transition, VIDEO | AUDIO),
        _ if id.ends_with("_filter") || id.contains("filter") => {
            (SourceKind::Filter, VIDEO | AUDIO)
        }
        _ => (SourceKind::Input, VIDEO),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Filter {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub settings: Map<String, Value>,
}

#[derive(Clone, Debug)]
pub struct Source {
    pub id: String,
    pub versioned_id: String,
    pub name: String,
    pub uuid: String,
    pub kind: SourceKind,
    pub caps: u32,
    pub settings: Map<String, Value>,
    pub volume: f32,
    pub muted: bool,
    pub mixers: u32,
    pub balance: f32,
    /// ns
    pub sync: i64,
    /// 0 = none, 1 = monitor only, 2 = monitor and output
    pub monitoring_type: i64,
    pub enabled: bool,
    pub filters: Vec<Filter>,
    /// Fields we do not interpret, preserved for saving.
    pub extra: Map<String, Value>,
}

impl Source {
    pub fn new(id: &str, name: &str) -> Self {
        let (kind, caps) = source_caps(id);
        Self {
            id: id.to_string(),
            versioned_id: id.to_string(),
            name: name.to_string(),
            uuid: new_uuid(),
            kind,
            caps,
            settings: Map::new(),
            volume: 1.0,
            muted: false,
            mixers: 0x3F,
            balance: 0.5,
            sync: 0,
            monitoring_type: 0,
            enabled: true,
            filters: Vec::new(),
            extra: Map::new(),
        }
    }
    pub fn has_audio(&self) -> bool {
        self.caps & flags::AUDIO != 0 && !matches!(self.kind, SourceKind::Scene | SourceKind::Group)
    }
    pub fn has_video(&self) -> bool {
        self.caps & flags::VIDEO != 0
    }
    pub fn setting_str(&self, key: &str) -> Option<&str> {
        self.settings.get(key).and_then(|v| v.as_str())
    }
    pub fn setting_i64(&self, key: &str) -> Option<i64> {
        self.settings.get(key).and_then(|v| v.as_i64())
    }
    pub fn setting_bool(&self, key: &str) -> Option<bool> {
        self.settings.get(key).and_then(|v| v.as_bool())
    }
}

/// Random v4 UUID without pulling in a crate.
pub fn new_uuid() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut b = [0u8; 16];
    for chunk in b.chunks_mut(8) {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        );
        chunk.copy_from_slice(&h.finish().to_le_bytes());
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// color_source_defaults_v1/v2/v3 (image-source/color-source.c):
/// (color 0xAABBGGRR, width, height).
pub fn color_source_defaults(id: &str) -> (u32, u32, u32) {
    match id {
        "color_source" => (0xFFFF_FFFF, 400, 400),
        "color_source_v2" => (0xFFFF_FFFF, 1920, 1080),
        _ => (0xFFD1_D1D1, 1920, 1080),
    }
}

/// Default font size: text_gdiplus v1 36 / later 256 (obs-text.cpp),
/// text_ft2_source v1 32 / v2 256 (text-freetype2.c).
pub fn text_default_size(id: &str) -> i64 {
    match id {
        "text_gdiplus" => 36,
        "text_ft2_source" => 32,
        _ => 256,
    }
}
