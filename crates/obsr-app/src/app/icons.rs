//! OBS' own icons as egui images and icon buttons.

pub use super::icons_data::ICONS;
use eframe::egui::{self, TextureHandle, TextureOptions, Vec2};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type Cache = Arc<Mutex<HashMap<&'static str, TextureHandle>>>;

/// The icon scaled to `size` points; an unknown name gives the default source icon.
pub fn image(ctx: &egui::Context, name: &str, size: f32) -> egui::Image<'static> {
    let (key, png) = ICONS
        .iter()
        .find(|i| i.0 == name)
        .or_else(|| ICONS.iter().find(|i| i.0 == "src_default"))
        .copied()
        .unwrap();
    let cache: Cache = ctx.data_mut(|d| d.get_temp_mut_or_default::<Cache>(egui::Id::unique("obs_icons")).clone());
    let mut c = cache.lock().unwrap();
    let t = c.entry(key).or_insert_with(|| {
        let i = eframe::icon_data::from_png_bytes(png).unwrap_or_default();
        let img = egui::ColorImage::from_rgba_unmultiplied([i.width as usize, i.height as usize], &i.rgba);
        ctx.load_texture(key, img, TextureOptions::LINEAR)
    });
    egui::Image::new((t.id(), Vec2::splat(size)))
}

/// A toolbar button showing only an icon (QToolButton / "icon-..." classes).
pub fn button(ui: &mut egui::Ui, name: &str, tip: &str) -> egui::Response {
    let i = image(ui.ctx(), name, 16.0);
    let r = ui.add(egui::Button::image(i).frame_when_inactive(false));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    if tip.is_empty() {
        r
    } else {
        r.on_hover_text(tip)
    }
}

/// An icon button that opens a menu.
pub fn menu(ui: &mut egui::Ui, name: &str, f: impl FnOnce(&mut egui::Ui)) {
    let b = egui::Button::image(image(ui.ctx(), name, 16.0)).frame_when_inactive(false);
    egui::containers::menu::MenuButton::from_button(b).ui(ui, f);
}

/// A row of a list with an icon in front (QListWidget).
pub fn list_item(ui: &mut egui::Ui, name: &str, text: &str, on: bool) -> egui::Response {
    let h = ui.spacing().interact_size.y + 2.0;
    let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, on, text));
    let v = ui.visuals();
    if on {
        ui.painter().rect(rect, 4.0, v.selection.bg_fill, v.selection.stroke, egui::StrokeKind::Inside);
    } else if r.hovered() {
        ui.painter().rect(rect, 4.0, v.widgets.hovered.weak_bg_fill, v.widgets.hovered.bg_stroke, egui::StrokeKind::Inside);
    }
    let at = egui::Rect::from_center_size(egui::pos2(rect.min.x + 16.0, rect.center().y), Vec2::splat(16.0));
    image(ui.ctx(), name, 16.0).paint_at(ui, at);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    p.text(egui::pos2(rect.min.x + 30.0, rect.center().y), egui::Align2::LEFT_CENTER, text, font, v.text_color());
    r
}

/// The icon OBS shows for a source type (obs_source_get_icon_type).
pub fn source(id: &str) -> &'static str {
    match id {
        "scene" => "src_scene",
        "group" => "src_group",
        "image_source" => "src_image",
        "color_source" | "color_source_v2" | "color_source_v3" => "src_brush",
        "slideshow" | "slideshow_v2" => "src_slideshow",
        "wasapi_input_capture" => "src_microphone",
        "wasapi_output_capture" => "set_audio",
        "wasapi_process_output_capture" => "src_windowaudio",
        "monitor_capture" => "set_video",
        "window_capture" => "src_window",
        "game_capture" => "src_gamepad",
        "dshow_input" => "src_camera",
        "text_gdiplus" | "text_gdiplus_v2" | "text_gdiplus_v3" | "text_ft2_source" | "text_ft2_source_v2" => "src_text",
        "ffmpeg_source" | "vlc_source" => "src_media",
        "browser_source" => "src_globe",
        _ => "src_default",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn all_icons_decode() {
        for (n, b) in super::ICONS {
            let i = eframe::icon_data::from_png_bytes(b).unwrap();
            assert_eq!((i.width, i.height), (40, 40), "{n}");
        }
    }
}
