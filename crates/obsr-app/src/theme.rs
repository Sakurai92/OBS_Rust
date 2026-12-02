//! OBS Studio's default "Yami" theme (frontend/data/themes/Yami.obt) mapped
//! onto egui: same palette, radii, paddings and fonts (Open Sans, bundled
//! by OBS too).

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle};

const fn hex(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

// OBS color palette
#[allow(dead_code)]
pub const BLUE1: Color32 = hex(0x718CDC);
pub const BLUE2: Color32 = hex(0x476BD7);
#[allow(dead_code)]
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
pub const WHITE1: Color32 = hex(0xFFFFFF);
pub const WHITE3: Color32 = hex(0xD2D2D2);
pub const WHITE4: Color32 = hex(0xB4B4B4);
pub const WHITE5: Color32 = hex(0x969696);

// Grey ramp, primary and base colors come from the selected theme variant
// (Yami_*.ovt); they're functions so the whole UI follows a theme switch.
#[derive(Clone, Copy)]
pub struct Palette {
    pub grey: [Color32; 8],
    pub primary: [Color32; 3],
    pub bg: [Color32; 3],
    pub text: Color32,
    pub text_muted: Color32,
    pub dark: bool,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

const YAMI: Palette = Palette {
    grey: [
        hex(0x5B6273),
        hex(0x4E5566),
        hex(0x464B59),
        hex(0x3C404D),
        hex(0x323540),
        hex(0x272A33),
        hex(0x1D1F26),
        hex(0x13141A),
    ],
    primary: [hex(0x284CB8), hex(0x476BD7), hex(0x718CDC)],
    bg: [hex(0x1D1F26), hex(0x272A33), hex(0x13141A)],
    text: hex(0xFFFFFF),
    text_muted: hex(0x969696),
    dark: true,
};

/// Theme ids as OBS stores them in user.ini ([Appearance] Theme).
pub const THEMES: [(&str, &str); 6] = [
    ("com.obsproject.Yami.Original", "Yami"),
    ("com.obsproject.Yami.Classic", "Classic"),
    ("com.obsproject.Yami.Grey", "Grey"),
    ("com.obsproject.Yami.Light", "Light"),
    ("com.obsproject.Yami.Acri", "Acri"),
    ("com.obsproject.Yami.Rachni", "Rachni"),
];

pub fn palette_for(id: &str) -> Palette {
    let mut p = YAMI;
    let g = |v: [(u8, u8, u8); 8]| v.map(|(r, g, b)| rgb(r, g, b));
    match id.rsplit('.').next().unwrap_or("") {
        "Classic" => {
            p.grey = g([
                (97, 97, 97),
                (134, 135, 134),
                (122, 121, 122),
                (76, 76, 76),
                (70, 69, 70),
                (31, 30, 31),
                (58, 57, 58),
                (46, 45, 46),
            ]);
            p.primary = [rgb(25, 52, 76), rgb(33, 71, 109), rgb(33, 71, 109)];
            p.bg = [p.grey[6], p.grey[5], rgb(76, 76, 76)];
        }
        "Grey" => {
            p.grey = g([
                (97, 97, 97),
                (87, 87, 87),
                (77, 77, 77),
                (67, 67, 67),
                (57, 57, 57),
                (47, 47, 47),
                (33, 33, 33),
                (21, 21, 21),
            ]);
            p.bg = [p.grey[6], p.grey[5], p.grey[7]];
        }
        "Light" => {
            p.grey = g([
                (140, 140, 140),
                (254, 254, 254),
                (254, 254, 254),
                (245, 245, 245),
                (236, 236, 236),
                (229, 229, 229),
                (211, 211, 211),
                (193, 193, 193),
            ]);
            p.primary = [rgb(140, 181, 255), rgb(178, 207, 255), rgb(178, 207, 255)];
            p.bg = [p.grey[6], p.grey[5], p.grey[7]];
            p.text = hex(0x0A0A0A);
            p.text_muted = hex(0x646464);
            p.dark = false;
        }
        "Acri" => {
            p.grey = g([
                (97, 97, 97),
                (87, 87, 87),
                (61, 61, 63),
                (22, 36, 88),
                (40, 40, 42),
                (24, 24, 25),
                (16, 16, 16),
                (9, 9, 9),
            ]);
            p.primary = [rgb(19, 26, 48), rgb(42, 58, 117), rgb(42, 58, 117)];
            p.bg = [p.grey[6], p.grey[5], p.grey[7]];
        }
        "Rachni" => {
            p.grey = g([
                (118, 121, 124),
                (110, 113, 114),
                (59, 65, 71),
                (49, 54, 59),
                (42, 46, 50),
                (35, 38, 41),
                (25, 27, 38),
                (21, 22, 23),
            ]);
            p.primary = [rgb(145, 76, 103), rgb(0, 188, 212), rgb(240, 96, 146)];
            p.bg = [p.grey[3], p.grey[5], rgb(34, 37, 40)];
        }
        _ => {}
    }
    p
}

static PALETTE: std::sync::RwLock<Palette> = std::sync::RwLock::new(YAMI);
static PENDING: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Queues a theme switch; applied on the next frame by [`poll`].
pub fn request(id: &str) {
    *PENDING.lock().unwrap() = Some(id.to_string());
}

pub fn poll(ctx: &egui::Context) {
    if let Some(id) = PENDING.lock().unwrap().take() {
        set_theme(ctx, &id);
    }
}

fn pal() -> Palette {
    *PALETTE.read().unwrap()
}

macro_rules! color_fns {
    ($($name:ident => $e:expr;)*) => {$(
        #[allow(non_snake_case, dead_code)]
        #[inline]
        pub fn $name() -> Color32 {
            let p = pal();
            let f: fn(&Palette) -> Color32 = $e;
            f(&p)
        }
    )*};
}

color_fns! {
    GREY1 => |p| p.grey[0];
    GREY2 => |p| p.grey[1];
    GREY3 => |p| p.grey[2];
    GREY4 => |p| p.grey[3];
    GREY5 => |p| p.grey[4];
    GREY6 => |p| p.grey[5];
    GREY7 => |p| p.grey[6];
    GREY8 => |p| p.grey[7];
    BG_WINDOW => |p| p.bg[0];
    BG_BASE => |p| p.bg[1];
    BG_PREVIEW => |p| p.bg[2];
    PRIMARY => |p| p.primary[0];
    PRIMARY_LIGHT => |p| p.primary[1];
    PRIMARY_LIGHTER => |p| p.primary[2];
    TEXT => |p| p.text;
    TEXT_MUTED => |p| p.text_muted;
    BORDER => |p| p.grey[3];
}

pub const RADIUS: u8 = 4;
/// Settings → Appearance: font scale (10 = 100%) and density (1 classic .. 4 comfortable).
static FONT_SCALE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(10);
static DENSITY: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(1);
static CURRENT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

fn scale() -> f32 {
    FONT_SCALE
        .load(std::sync::atomic::Ordering::Relaxed)
        .clamp(5, 20) as f32
        / 10.0
}

/// font_base: 10pt at 96 dpi (× font scale)
#[allow(non_snake_case)]
pub fn FONT_BASE() -> f32 {
    13.0 * scale()
}
/// font_small: 8pt (× font scale)
#[allow(non_snake_case)]
pub fn FONT_SMALL() -> f32 {
    10.7 * scale()
}

/// Apply OBS' FontScale / Density (obsFontScale / obsPadding theme variables).
pub fn set_appearance(font_scale: i32, density: i32) {
    use std::sync::atomic::Ordering::Relaxed;
    if FONT_SCALE.swap(font_scale, Relaxed) != font_scale
        || DENSITY.swap(density, Relaxed) != density
    {
        let cur = CURRENT.lock().unwrap().clone();
        request(if cur.is_empty() {
            "com.obsproject.Yami.Original"
        } else {
            &cur
        });
    }
}

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    set_theme(ctx, "com.obsproject.Yami.Original");
}

/// Switches the theme variant at runtime (設定 → 外観 → テーマ).
pub fn set_theme(ctx: &egui::Context, id: &str) {
    *CURRENT.lock().unwrap() = id.to_string();
    let p = palette_for(id);
    // obsPadding: classic 1, compact 2, normal 4, comfortable 6 (getPaddingForDensityId)
    let pad = match DENSITY.load(std::sync::atomic::Ordering::Relaxed) {
        2 => 0.75,
        3 => 1.25,
        4 => 1.6,
        _ => 1.0,
    };
    *PALETTE.write().unwrap() = p;
    ctx.set_theme(if p.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    ctx.global_style_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(FONT_SMALL())),
            (TextStyle::Body, FontId::proportional(FONT_BASE())),
            (TextStyle::Button, FontId::proportional(FONT_BASE())),
            (TextStyle::Heading, FontId::new(FONT_BASE() * 1.1, bold())),
            (TextStyle::Monospace, FontId::monospace(12.0 * scale())),
        ]
        .into();
        let sp = &mut s.spacing;
        sp.item_spacing = egui::vec2(4.0, 4.0) * pad;
        sp.button_padding = egui::vec2(8.0, 3.0) * pad;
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
        v.dark_mode = p.dark;
        v.override_text_color = None;
        v.window_fill = BG_WINDOW();
        v.panel_fill = BG_WINDOW();
        v.faint_bg_color = BG_BASE();
        v.extreme_bg_color = GREY4(); // --input_bg
        v.code_bg_color = GREY8();
        v.window_stroke = Stroke::new(1.0, BORDER());
        v.window_corner_radius = CornerRadius::same(RADIUS);
        v.menu_corner_radius = CornerRadius::same(RADIUS);
        v.window_shadow = egui::epaint::Shadow::NONE;
        v.popup_shadow = egui::epaint::Shadow::NONE;
        v.hyperlink_color = BLUE2;
        v.selection.bg_fill = PRIMARY();
        v.selection.stroke = Stroke::new(1.0, TEXT());
        v.text_cursor.stroke = Stroke::new(1.0, TEXT());
        v.slider_trailing_fill = true;
        v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 2.0 };
        v.striped = false;
        v.indent_has_left_vline = false;

        let r = CornerRadius::same(RADIUS);
        let w = &mut v.widgets;
        // labels, separators, frames
        w.noninteractive.bg_fill = BG_BASE();
        w.noninteractive.weak_bg_fill = BG_BASE();
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER());
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT());
        w.noninteractive.corner_radius = r;
        // buttons / inputs: --button_bg = grey4, border = button_bg
        w.inactive.bg_fill = GREY4();
        w.inactive.weak_bg_fill = GREY4();
        w.inactive.bg_stroke = Stroke::new(1.0, GREY4());
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT());
        w.inactive.corner_radius = r;
        w.inactive.expansion = 0.0;
        // hover: grey3 with grey1 border
        w.hovered.bg_fill = GREY3();
        w.hovered.weak_bg_fill = GREY3();
        w.hovered.bg_stroke = Stroke::new(1.0, GREY1());
        w.hovered.fg_stroke = Stroke::new(1.0, TEXT());
        w.hovered.corner_radius = r;
        w.hovered.expansion = 0.0;
        // pressed: grey7
        w.active.bg_fill = GREY7();
        w.active.weak_bg_fill = GREY7();
        w.active.bg_stroke = Stroke::new(1.0, GREY1());
        w.active.fg_stroke = Stroke::new(1.0, TEXT());
        w.active.corner_radius = r;
        w.active.expansion = 0.0;
        w.open.bg_fill = GREY4();
        w.open.weak_bg_fill = GREY3();
        w.open.bg_stroke = Stroke::new(1.0, GREY1());
        w.open.fg_stroke = Stroke::new(1.0, TEXT());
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
