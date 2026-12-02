//! OBS' own icons (frontend/data/themes/Dark, forms/images), rendered from
#![allow(dead_code)]
//! SVG by egui_extras.

use eframe::egui::{self, ImageSource};

macro_rules! icons {
    ($($name:ident => $path:literal),* $(,)?) => {
        $(pub fn $name() -> ImageSource<'static> {
            egui::include_image!(concat!("../assets/icons/", $path))
        })*
    };
}

icons! {
    plus => "plus.svg",
    minus => "minus.svg",
    trash => "trash.svg",
    up => "up.svg",
    down => "down.svg",
    cogs => "cogs.svg",
    gear => "settings/general.svg",
    dots_vert => "dots-vert.svg",
    filter => "filter.svg",
    visible => "visible.svg",
    invisible => "color/invisible.svg",
    locked => "locked.svg",
    unlocked => "color/unlocked.svg",
    mute => "mute.svg",
    headphones => "headphones.svg",
    headphones_off => "headphones-off.svg",
    unmute => "settings/audio.svg",
    close => "close.svg",
    popout => "popout.svg",
    expand => "expand.svg",
    collapse => "collapse.svg",
    media_pause => "media-pause.svg",
    media_play => "media/media_play.svg",
    media_stop => "media/media_stop.svg",
    media_restart => "media/media_restart.svg",
    save => "save.svg",
    interact => "interact.svg",
    refresh => "refresh.svg",
    rec_active => "color/recording-active.svg",
    rec_inactive => "recording-inactive.svg",
    rec_pause => "color/recording-pause.svg",
    stream_active => "color/streaming-active.svg",
    stream_inactive => "streaming-inactive.svg",
    net_excellent => "color/network-excellent.svg",
    net_disconnected => "network-disconnected.svg",
    net_inactive => "network-inactive.svg",
    no_sources => "no_sources.svg",
    // settings pages
    set_general => "settings/general.svg",
    set_appearance => "settings/appearance.svg",
    set_stream => "settings/stream.svg",
    set_output => "settings/output.svg",
    set_audio => "settings/audio.svg",
    set_video => "settings/video.svg",
    set_hotkeys => "settings/hotkeys.svg",
    set_accessibility => "settings/accessibility.svg",
    set_advanced => "settings/advanced.svg",
    // source types
    src_default => "sources/default.svg",
    src_image => "sources/image.svg",
    src_brush => "sources/brush.svg",
    src_camera => "sources/camera.svg",
    src_mic => "sources/microphone.svg",
    src_speaker => "settings/audio.svg",
    src_slideshow => "sources/slideshow.svg",
    src_game => "sources/gamepad.svg",
    src_window => "sources/window.svg",
    src_monitor => "settings/video.svg",
    src_text => "sources/text.svg",
    src_media => "sources/media.svg",
    src_browser => "sources/globe.svg",
    src_scene => "sources/scene.svg",
    src_group => "sources/group.svg",
    src_app_audio => "sources/windowaudio.svg",
}

/// OBS' icon for a source type (OBSBasic::GetSourceIcon).
pub fn for_source(id: &str) -> ImageSource<'static> {
    match id {
        "image_source" => src_image(),
        "color_source" | "color_source_v2" | "color_source_v3" => src_brush(),
        "slideshow" | "slideshow_v2" => src_slideshow(),
        "dshow_input" | "av_capture_input" | "decklink-input" => src_camera(),
        "wasapi_input_capture" | "asio_input_capture" => src_mic(),
        "wasapi_output_capture" => src_speaker(),
        "wasapi_process_output_capture" => src_app_audio(),
        "game_capture" => src_game(),
        "window_capture" => src_window(),
        "monitor_capture" => src_monitor(),
        "text_gdiplus" | "text_gdiplus_v2" | "text_gdiplus_v3" | "text_ft2_source"
        | "text_ft2_source_v2" => src_text(),
        "ffmpeg_source" | "vlc_source" => src_media(),
        "browser_source" => src_browser(),
        "scene" => src_scene(),
        "group" => src_group(),
        _ => src_default(),
    }
}

/// A fixed-size icon image.
pub fn img(src: ImageSource<'static>, size: f32) -> egui::Image<'static> {
    egui::Image::new(src).fit_to_exact_size(egui::vec2(size, size))
}
