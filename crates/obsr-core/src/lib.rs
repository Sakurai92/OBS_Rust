//! obs-rs core: a Rust port of the platform-independent parts of libobs.
//!
//! Ported from obs-studio (https://github.com/obsproject/obs-studio),
//! Copyright (C) 2013-2026 Lain Bailey and OBS Project contributors,
//! licensed GPL-2.0-or-later. This port is distributed under the same license.
//!
//! Memory design differences from libobs are marked with `MEMORY:` comments.

pub mod golive;
pub mod audio;
pub mod audio_filters;
pub mod autoconfig;
pub mod caption;
pub mod collection;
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
