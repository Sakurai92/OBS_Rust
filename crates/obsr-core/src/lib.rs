//! obs-rs core: a Rust port of the platform-independent parts of libobs.
//!
//! Ported from obs-studio (https://github.com/obsproject/obs-studio),
//! Copyright (C) 2013-2026 Lain Bailey and OBS Project contributors,
//! licensed GPL-2.0-or-later. This port is distributed under the same license.
//!
//! Memory design differences from libobs are marked with `MEMORY:` comments.

static CONFIG_ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Portable mode: keep everything next to the program (before any other use).
pub fn set_config_root(p: std::path::PathBuf) {
    let _ = CONFIG_ROOT.set(p);
}

/// Folder that holds `obs-rust` (GetAppConfigPath): %APPDATA% or portable.
pub fn config_root() -> std::path::PathBuf {
    CONFIG_ROOT
        .get()
        .cloned()
        .or_else(|| std::env::var_os("APPDATA").map(std::path::PathBuf::from))
        .unwrap_or_else(|| ".".into())
}

pub mod golive;
pub mod audio;
pub mod audio_filters;
pub mod autoconfig;
pub mod caption;
pub mod collection;
pub mod editing;
pub mod color;
pub mod flv;
pub mod hotkey;
pub mod importers;
pub mod locale;
pub mod lut;
pub mod math;
pub mod noise_suppress;
pub mod profile;
pub mod python;
pub mod replay;
pub mod rtmp;
pub mod scene;
pub mod slideshow;
pub mod scripting;
pub mod script_gfx;
pub mod scripting_api;
pub mod services;
pub mod source;
pub mod theme;
pub mod transition;
pub mod updater;
pub mod youtube;
pub mod video_filters;
pub mod video_io;

pub use audio::{AudioMixer, SourceAudio};
pub use collection::SceneCollection;
pub use math::{Affine2, Vec2};
pub use scene::{Align, BoundsType, Crop, Scene, SceneItem};
pub use source::{Source, SourceKind};
pub use video_io::{VideoFormat, VideoFrame, VideoOutput, VideoOutputInfo};

/// obs_output_stop codes shown to the user (OBS_OUTPUT_*).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopCode {
    BadPath,
    ConnectFailed,
    InvalidStream,
    Error,
    Disconnected,
    Unsupported,
    NoSpace,
    EncodeError,
}
