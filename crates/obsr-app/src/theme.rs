//! OBS Studio's default "Yami" theme (frontend/data/themes/Yami.obt) mapped
//! onto egui: same palette, radii, paddings and fonts (Open Sans, bundled
//! by OBS too).

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle};

const fn hex(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

// OBS color palette
pub const BLUE1: Color32 = hex(0x718CDC);
pub const BLUE2: Color32 = hex(0x476BD7);
pub const BLUE3: Color32 = hex(0x284CB8);
#[allow(dead_code)]
pub const BLUE4: Color32 = hex(0x213E97);
#[allow(dead_code)]
pub const BLUE6: Color32 = hex(0x162A64);
pub const RED2: Color32 = hex(0xE33B57);
pub const RED5: Color32 = hex(0x7D1224);
pub const GREEN2: Color32 = hex(0x37D247);
pub const GREEN5: Color32 = hex(0x17641E);
pub const YELLOW2: Color32 = hex(0xE5AF24);
pub const YELLOW5: Color32 = hex(0x6E520D);
pub const GREY1: Color32 = hex(0x5B6273);
#[allow(dead_code)]
pub const GREY2: Color32 = hex(0x4E5566);
pub const GREY3: Color32 = hex(0x464B59);
pub const GREY4: Color32 = hex(0x3C404D);
pub const GREY5: Color32 = hex(0x323540);
pub const GREY6: Color32 = hex(0x272A33);
pub const GREY7: Color32 = hex(0x1D1F26);
pub const GREY8: Color32 = hex(0x13141A);
pub const WHITE1: Color32 = hex(0xFFFFFF);
pub const WHITE3: Color32 = hex(0xD2D2D2);
pub const WHITE4: Color32 = hex(0xB4B4B4);
pub const WHITE5: Color32 = hex(0x969696);

// Base theme colors
pub const BG_WINDOW: Color32 = GREY7;
pub const BG_BASE: Color32 = GREY6;
pub const BG_PREVIEW: Color32 = GREY8;
pub const PRIMARY: Color32 = BLUE3;
pub const PRIMARY_LIGHT: Color32 = BLUE2;
pub const PRIMARY_LIGHTER: Color32 = BLUE1;
pub const TEXT: Color32 = WHITE1;
pub const TEXT_MUTED: Color32 = WHITE5;
pub const BORDER: Color32 = GREY4;

pub const RADIUS: u8 = 4;
/// font_base: 10pt at 96 dpi
pub const FONT_BASE: f32 = 13.0;
/// font_small: 8pt
pub const FONT_SMALL: f32 = 10.7;

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_theme(egui::Theme::Dark);
    ctx.global_style_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(FONT_SMALL)),
            (TextStyle::Body, FontId::proportional(FONT_BASE)),
            (TextStyle::Button, FontId::proportional(FONT_BASE)),
            (TextStyle::Heading, FontId::new(FONT_BASE * 1.1, bold())),
            (TextStyle::Monospace, FontId::monospace(12.0)),
        ]
        .into();
        let sp = &mut s.spacing;
        sp.item_spacing = egui::vec2(4.0, 4.0);
        sp.button_padding = egui::vec2(8.0, 3.0);
        sp.menu_margin = Margin::same(2);
        sp.window_margin = Margin::same(8);
        sp.interact_size = egui::vec2(24.0, 24.0);
        sp.icon_width = 16.0;
        sp.icon_spacing = 6.0;
        sp.combo_height = 300.0;
        sp.scroll.bar_width = 12.0;
        sp.scroll.floating = false;
        sp.scroll.bar_inner_margin = 0.0;
        sp.scroll.bar_outer_margin = 0.0;

        let v = &mut s.visuals;
        v.dark_mode = true;
        v.override_text_color = None;
        v.window_fill = BG_WINDOW;
        v.panel_fill = BG_WINDOW;
        v.faint_bg_color = BG_BASE;
        v.extreme_bg_color = GREY4; // --input_bg
        v.code_bg_color = GREY8;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = CornerRadius::same(RADIUS);
        v.menu_corner_radius = CornerRadius::same(RADIUS);
        v.window_shadow = egui::epaint::Shadow::NONE;
        v.popup_shadow = egui::epaint::Shadow::NONE;
        v.hyperlink_color = BLUE2;
        v.selection.bg_fill = PRIMARY;
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.text_cursor.stroke = Stroke::new(1.0, TEXT);
        v.slider_trailing_fill = true;
        v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 2.0 };
        v.striped = false;
        v.indent_has_left_vline = false;

        let r = CornerRadius::same(RADIUS);
        let w = &mut v.widgets;
        // labels, separators, frames
        w.noninteractive.bg_fill = BG_BASE;
        w.noninteractive.weak_bg_fill = BG_BASE;
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.corner_radius = r;
        // buttons / inputs: --button_bg = grey4, border = button_bg
        w.inactive.bg_fill = GREY4;
        w.inactive.weak_bg_fill = GREY4;
        w.inactive.bg_stroke = Stroke::new(1.0, GREY4);
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        w.inactive.corner_radius = r;
        w.inactive.expansion = 0.0;
        // hover: grey3 with grey1 border
        w.hovered.bg_fill = GREY3;
        w.hovered.weak_bg_fill = GREY3;
        w.hovered.bg_stroke = Stroke::new(1.0, GREY1);
        w.hovered.fg_stroke = Stroke::new(1.0, TEXT);
        w.hovered.corner_radius = r;
        w.hovered.expansion = 0.0;
        // pressed: grey7
        w.active.bg_fill = GREY7;
        w.active.weak_bg_fill = GREY7;
        w.active.bg_stroke = Stroke::new(1.0, GREY1);
        w.active.fg_stroke = Stroke::new(1.0, TEXT);
        w.active.corner_radius = r;
        w.active.expansion = 0.0;
        w.open.bg_fill = GREY4;
        w.open.weak_bg_fill = GREY3;
        w.open.bg_stroke = Stroke::new(1.0, GREY1);
        w.open.fg_stroke = Stroke::new(1.0, TEXT);
        w.open.corner_radius = r;
    });
}

/// Open Sans (as OBS) with a Japanese system font as fallback.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "OpenSans".into(),
        egui::FontData::from_static(include_bytes!("../assets/fonts/OpenSans-Regular.ttf")).into(),
    );
    fonts.font_data.insert(
        "OpenSansBold".into(),
        egui::FontData::from_static(include_bytes!("../assets/fonts/OpenSans-Bold.ttf")).into(),
    );
    let mut jp = None;
    let mut jp_bold = None;
    #[cfg(windows)]
    {
        let dir = std::path::PathBuf::from(
            std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()),
        )
        .join("Fonts");
        // Yu Gothic UI (index 1 in YuGothM/YuGothB.ttc) is what Qt falls back to
        for (f, idx, bold) in [
            ("YuGothM.ttc", 1u32, false),
            ("YuGothB.ttc", 1, true),
            ("meiryo.ttc", 2, false),
            ("meiryob.ttc", 2, true),
            ("msgothic.ttc", 0, false),
        ] {
            let slot = if bold { &mut jp_bold } else { &mut jp };
            if slot.is_some() {
                continue;
            }
            if let Ok(bytes) = std::fs::read(dir.join(f)) {
                let mut d = egui::FontData::from_owned(bytes);
                d.index = idx;
                let name = format!("jp{}", if bold { "b" } else { "" });
                fonts.font_data.insert(name.clone(), d.into());
                *slot = Some(name);
            }
        }
    }
    let jp_bold = jp_bold.or(jp.clone());
    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    prop.insert(0, "OpenSans".into());
    if let Some(j) = &jp {
        prop.insert(1, j.clone());
    }
    let mut b = vec!["OpenSansBold".to_string()];
    if let Some(j) = &jp_bold {
        b.push(j.clone());
    }
    b.extend(
        fonts
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default(),
    );
    fonts.families.insert(bold(), b);
    if let Some(j) = &jp {
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push(j.clone());
    }
    ctx.set_fonts(fonts);
}
