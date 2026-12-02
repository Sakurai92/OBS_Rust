//! OBS_Rust frontend: OBS-style layout (preview + Scenes / Sources / Audio
//! Mixer / Scene Transitions / Controls docks) built with egui.
//! Port (by behaviour) of obs-studio/frontend (OBSBasic). GPL-2.0-or-later.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
mod hdrwin;
#[cfg(windows)]
mod icons;
mod locale;
#[cfg(windows)]
mod paths;
#[cfg(windows)]
mod props;
mod services;
#[cfg(windows)]
mod theme;

#[cfg(windows)]
fn main() -> eframe::Result {
    app::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("OBS_Rust の画面は現在 Windows 専用です。");
}
