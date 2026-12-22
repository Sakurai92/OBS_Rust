//! Windows backends for obs-rs.
//!
//! Ports (by behaviour) of: libobs-d3d11 (subset), plugins/win-capture
//! (WGC monitor/window capture), plugins/win-wasapi, and the recording /
//! streaming outputs. GPL-2.0-or-later, derived from obs-studio.

pub mod clock;
pub mod ffmpeg_in;
pub mod ffmpeg_out;
#[cfg(windows)]
pub mod process;
pub mod shot;

#[cfg(windows)]
pub mod browser;
#[cfg(windows)]
pub mod browser_api;
#[cfg(windows)]
pub mod capture;
#[cfg(windows)]
pub mod capture_legacy;
#[cfg(windows)]
pub mod compositor;
#[cfg(windows)]
pub mod d3d;
#[cfg(windows)]
pub mod engine;
#[cfg(windows)]
pub mod luma_wipes;
#[cfg(windows)]
pub mod multitrack;
#[cfg(windows)]
pub mod game_capture;
#[cfg(windows)]
pub mod hotkeys;
#[cfg(windows)]
pub mod tray;
#[cfg(windows)]
pub mod captions;
#[cfg(windows)]
pub mod image;
#[cfg(windows)]
pub mod mf_capture;
#[cfg(windows)]
pub mod mf_encode;
#[cfg(windows)]
pub mod mf_media;
#[cfg(windows)]
pub mod native_out;
#[cfg(windows)]
pub mod text;
#[cfg(windows)]
pub mod virtualcam;
#[cfg(windows)]
pub mod vst;
#[cfg(windows)]
pub mod wasapi;
#[cfg(windows)]
pub mod websocket_backend;
#[cfg(windows)]
pub mod websocket_ext;
#[cfg(windows)]
pub mod websocket_more;

#[cfg(windows)]
pub use engine::{Engine, EngineStats, OutputKind, PreviewFrame};
pub mod websocket;

/// Non-cryptographic-grade but unpredictable bytes (RandomState is seeded
/// from the OS RNG), used for obs-websocket salts and challenges.
pub fn random_bytes(n: usize) -> Vec<u8> {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut out = Vec::with_capacity(n + 8);
    let mut i = 0u64;
    while out.len() < n {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(i);
        out.extend_from_slice(&h.finish().to_le_bytes());
        i += 1;
    }
    out.truncate(n);
    out
}
