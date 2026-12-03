//! Windows backends for obs-rs.
//!
//! Ports (by behaviour) of: libobs-d3d11 (subset), plugins/win-capture
//! (WGC monitor/window capture), plugins/win-wasapi, and the recording /
//! streaming outputs. GPL-2.0-or-later, derived from obs-studio.

pub mod clock;
pub mod ffmpeg_in;
pub mod ffmpeg_out;

#[cfg(windows)]
pub mod capture;
#[cfg(windows)]
pub mod compositor;
#[cfg(windows)]
pub mod d3d;
#[cfg(windows)]
pub mod engine;
#[cfg(windows)]
pub mod hotkeys;
#[cfg(windows)]
pub mod image;
#[cfg(windows)]
pub mod text;
#[cfg(windows)]
pub mod wasapi;

#[cfg(windows)]
pub use engine::{Engine, EngineStats, OutputKind, PreviewFrame};
