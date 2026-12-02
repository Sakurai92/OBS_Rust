//! Windows backends for obs-rs.
//!
//! Ports (by behaviour) of: libobs-d3d11 (subset), plugins/win-capture
//! (WGC monitor/window capture), plugins/win-wasapi, and the recording /
//! streaming outputs. GPL-2.0-or-later, derived from obs-studio.

pub mod clock;
pub mod ffmpeg_out;
pub mod lut;
pub mod media;

#[cfg(windows)]
pub mod asio;
#[cfg(windows)]
pub mod browser;
#[cfg(windows)]
pub mod camera;
#[cfg(windows)]
pub mod captions;
#[cfg(windows)]
pub mod capture;
#[cfg(windows)]
pub mod capture_alt;
#[cfg(windows)]
pub mod compositor;
#[cfg(windows)]
pub mod d3d;
#[cfg(windows)]
pub mod decklink;
#[cfg(windows)]
pub mod engine;
#[cfg(windows)]
pub mod game_capture;
#[cfg(windows)]
pub mod hotkeys;
#[cfg(windows)]
pub mod nvafx;
#[cfg(windows)]
pub mod nvenc;
#[cfg(windows)]
mod nvenc_sys;
#[cfg(windows)]
pub mod nvfx;
#[cfg(windows)]
pub mod sources;
#[cfg(windows)]
pub mod tray;
#[cfg(windows)]
pub mod virtualcam;
#[cfg(windows)]
pub mod vst;
#[cfg(windows)]
pub mod wasapi;

#[cfg(windows)]
pub use engine::{Engine, EngineStats, OutputKind, PreviewFrame, ViewTarget};
