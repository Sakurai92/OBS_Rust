//! Generic property editors (a small stand-in for libobs obs_properties):
//! each filter / transition id has a list of parameters with the same
//! settings keys, ranges and defaults as OBS.

use eframe::egui::{self, Color32};
use serde_json::{Map, Value};

pub enum Kind {
    Float(f64, f64, f64),
    Int(i64, i64, i64),
    Bool(bool),
    /// OBS 0xAABBGGRR colour; bool = has alpha
    Color(u32, bool),
    Choice(&'static [(&'static str, &'static str)], &'static str),
    /// integer-valued list (OBS_COMBO_FORMAT_INT)
    IntChoice(&'static [(i64, &'static str)], i64),
    File,
}

pub struct Param {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: Kind,
}

const NVAFX_METHODS: &[(&str, &str)] = &[
    ("denoiser", "NVIDIA ノイズ除去"),
    ("dereverb", "NVIDIA ルームエコー除去"),
    (
        "dereverb_denoiser",
        "NVIDIA ノイズ除去 + NVIDIA ルームエコー除去",
    ),
];

const fn p(key: &'static str, label: &'static str, kind: Kind) -> Param {
    Param { key, label, kind }
}

const KEY_TYPES: &[(&str, &str)] = &[
    ("green", "緑"),
    ("blue", "青"),
    ("magenta", "マゼンタ"),
    ("custom", "カスタム"),
];
const KEY_TYPES_CK: &[(&str, &str)] = &[
    ("green", "緑"),
    ("blue", "青"),
    ("red", "赤"),
    ("magenta", "マゼンタ"),
    ("custom", "カスタム"),
];
const DIRS: &[(&str, &str)] = &[
    ("left", "左"),
    ("right", "右"),
    ("up", "上"),
    ("down", "下"),
];
const MASK_TYPES: &[(&str, &str)] = &[
    ("mask_color_filter.effect", "アルファマスク（色チャンネル）"),
    (
        "mask_alpha_filter.effect",
        "アルファマスク（アルファチャンネル）",
    ),
    ("blend_mul_filter.effect", "乗算"),
    ("blend_add_filter.effect", "加算"),
    ("blend_sub_filter.effect", "減算"),
];
const NS_METHODS: &[(&str, &str)] = &[
    ("speex", "Speex (低品質、CPU使用率低)"),
    ("rnnoise", "RNNoise (高品質、CPU使用率高)"),
];
const NV_MODES: &[(i64, &str)] = &[
    (0, "品質"),
    (1, "パフォーマンス"),
    (2, "品質 (椅子の検出)"),
    (3, "パフォーマンス (椅子の検出)"),
];
const TONEMAPS: &[(i64, &str)] = &[(0, "SDR: Reinhard"), (1, "HDR: MaxRGB"), (2, "SDR: MaxRGB")];
const MATTE_LAYOUTS: &[(i64, &str)] = &[
    (0, "横並び (スティンガー左, マット右)"),
    (1, "縦並び (スティンガー上, マット下)"),
    (2, "別のファイル"),
    (3, "マスクのみ"),
];
const DETECTORS: &[(&str, &str)] = &[("RMS", "RMS"), ("peak", "ピーク")];
const PRESETS: &[(&str, &str)] = &[("expander", "エキスパンダー"), ("gate", "ゲート")];
const SAMPLING: &[(&str, &str)] = &[
    ("point", "ポイント"),
    ("bilinear", "バイリニア"),
    ("bicubic", "バイキュービック"),
    ("lanczos", "ランチョス"),
    ("area", "エリア"),
];
const LUMA_IMAGES: &[(&str, &str)] = &[
    ("linear-h.png", "線形（水平）"),
    ("linear-v.png", "線形（垂直）"),
    ("linear-topleft.png", "線形（左上）"),
    ("linear-topright.png", "線形（右上）"),
    ("barndoor-h.png", "バーンドア（水平）"),
    ("barndoor-v.png", "バーンドア（垂直）"),
    ("barndoor-topleft.png", "バーンドア（左上）"),
    ("barndoor-botleft.png", "バーンドア（左下）"),
    ("blinds-h.png", "ブラインド"),
    ("box-topleft.png", "ボックス（左上）"),
    ("box-topright.png", "ボックス（右上）"),
    ("box-botleft.png", "ボックス（左下）"),
    ("box-botright.png", "ボックス（右下）"),
    ("burst.png", "バースト"),
    ("checkerboard-small.png", "チェッカーボード"),
    ("circles.png", "円"),
    ("clock.png", "時計"),
    ("cloud.png", "雲"),
    ("curtain.png", "カーテン"),
    ("fan.png", "扇"),
    ("fractal.png", "フラクタル"),
    ("iris.png", "アイリス"),
    ("parallel-zigzag-h.png", "平行ジグザグ（水平）"),
    ("parallel-zigzag-v.png", "平行ジグザグ（垂直）"),
    ("sinus9.png", "正弦波"),
    ("spiral.png", "スパイラル"),
    ("square.png", "四角"),
    ("squares.png", "四角形"),
    ("stripes.png", "ストライプ"),
    ("strips-h.png", "細長（水平）"),
    ("strips-v.png", "細長（垂直）"),
    ("watercolor.png", "水彩"),
    ("zigzag-h.png", "ジグザグ（水平）"),
    ("zigzag-v.png", "ジグザグ（垂直）"),
];

/// Parameters for an OBS filter or transition id.
pub fn params(id: &str) -> Vec<Param> {
    use Kind::*;
    match id {
        "gain_filter" => vec![p("db", "ゲイン (dB)", Float(-30.0, 30.0, 0.0))],
        "noise_gate_filter" => vec![
            p(
                "close_threshold",
                "閉じる閾値 (dB)",
                Float(-96.0, 0.0, -32.0),
            ),
            p("open_threshold", "開く閾値 (dB)", Float(-96.0, 0.0, -26.0)),
            p("attack_time", "アタック (ms)", Int(0, 10000, 25)),
            p("hold_time", "ホールド (ms)", Int(0, 10000, 200)),
            p("release_time", "リリース (ms)", Int(0, 10000, 150)),
        ],
        "compressor_filter" => vec![
            p("ratio", "比率", Float(1.0, 32.0, 10.0)),
            p("threshold", "閾値 (dB)", Float(-60.0, 0.0, -18.0)),
            p("attack_time", "アタック (ms)", Int(1, 500, 6)),
            p("release_time", "リリース (ms)", Int(1, 1000, 60)),
            p("output_gain", "出力ゲイン (dB)", Float(-32.0, 32.0, 0.0)),
        ],
        "limiter_filter" => vec![
            p("threshold", "閾値 (dB)", Float(-60.0, 0.0, -6.0)),
            p("release_time", "リリース (ms)", Int(1, 1000, 60)),
        ],
        "expander_filter" => vec![
            p("presets", "プリセット", Choice(PRESETS, "expander")),
            p("ratio", "比率", Float(1.0, 20.0, 2.0)),
            p("threshold", "閾値 (dB)", Float(-60.0, 0.0, -40.0)),
            p("attack_time", "アタック (ms)", Int(1, 100, 10)),
            p("release_time", "リリース (ms)", Int(1, 1000, 50)),
            p("output_gain", "出力ゲイン (dB)", Float(-32.0, 32.0, 0.0)),
            p("detector", "検出", Choice(DETECTORS, "RMS")),
        ],
        "upward_compressor_filter" => vec![
            p("ratio", "比率", Float(0.0, 1.0, 0.5)),
            p("threshold", "閾値 (dB)", Float(-60.0, 0.0, -20.0)),
            p("attack_time", "アタック (ms)", Int(1, 100, 10)),
            p("release_time", "リリース (ms)", Int(1, 1000, 50)),
            p("output_gain", "出力ゲイン (dB)", Float(-32.0, 32.0, 0.0)),
            p("knee_width", "ニー幅 (dB)", Int(0, 20, 10)),
        ],
        "basic_eq_filter" => vec![
            p("high", "高 (dB)", Float(-20.0, 20.0, 0.0)),
            p("mid", "中 (dB)", Float(-20.0, 20.0, 0.0)),
            p("low", "低 (dB)", Float(-20.0, 20.0, 0.0)),
        ],
        "noise_suppress_filter" | "noise_suppress_filter_v2" => vec![
            p("method", "方式", Choice(NS_METHODS, "rnnoise")),
            p("suppress_level", "抑制レベル (Speex, dB)", Int(-60, 0, -30)),
        ],
        "invert_polarity_filter" => vec![],
        "color_filter_v2" => vec![
            p("gamma", "ガンマ", Float(-3.0, 3.0, 0.0)),
            p("contrast", "コントラスト", Float(-4.0, 4.0, 0.0)),
            p("brightness", "明るさ", Float(-1.0, 1.0, 0.0)),
            p("saturation", "彩度", Float(-1.0, 5.0, 0.0)),
            p("hue_shift", "色相シフト", Float(-180.0, 180.0, 0.0)),
            p("opacity", "不透明度", Float(0.0, 1.0, 1.0)),
            p("color_multiply", "乗算する色", Color(0x00FFFFFF, false)),
            p("color_add", "加算する色", Color(0x00000000, false)),
        ],
        "chroma_key_filter_v2" => vec![
            p(
                "key_color_type",
                "キーの色の種類",
                Choice(KEY_TYPES, "green"),
            ),
            p("key_color", "キーの色", Color(0x00FF00, false)),
            p("similarity", "類似性 (1-1000)", Int(1, 1000, 400)),
            p("smoothness", "滑らかさ (1-1000)", Int(1, 1000, 80)),
            p("spill", "キーカラー流出低減 (1-1000)", Int(1, 1000, 100)),
            p("opacity", "不透明度", Float(0.0, 1.0, 1.0)),
            p("contrast", "コントラスト", Float(-4.0, 4.0, 0.0)),
            p("brightness", "明るさ", Float(-1.0, 1.0, 0.0)),
            p("gamma", "ガンマ", Float(-1.0, 1.0, 0.0)),
        ],
        "color_key_filter_v2" => vec![
            p(
                "key_color_type",
                "キーの色の種類",
                Choice(KEY_TYPES_CK, "green"),
            ),
            p("key_color", "キーの色", Color(0x00FF00, false)),
            p("similarity", "類似性 (1-1000)", Int(1, 1000, 80)),
            p("smoothness", "滑らかさ (1-1000)", Int(1, 1000, 50)),
            p("opacity", "不透明度", Float(0.0, 1.0, 1.0)),
            p("contrast", "コントラスト", Float(-4.0, 4.0, 0.0)),
            p("brightness", "明るさ", Float(-1.0, 1.0, 0.0)),
            p("gamma", "ガンマ", Float(-1.0, 1.0, 0.0)),
        ],
        "luma_key_filter_v2" => vec![
            p("luma_max", "輝度最大", Float(0.0, 1.0, 1.0)),
            p(
                "luma_max_smooth",
                "輝度最大の滑らかさ",
                Float(0.0, 1.0, 0.0),
            ),
            p("luma_min", "輝度最小", Float(0.0, 1.0, 0.0)),
            p(
                "luma_min_smooth",
                "輝度最小の滑らかさ",
                Float(0.0, 1.0, 0.0),
            ),
        ],
        "crop_filter" => vec![
            p("relative", "相対", Bool(true)),
            p("left", "左", Int(-8192, 8192, 0)),
            p("top", "上", Int(-8192, 8192, 0)),
            p("right", "右", Int(-8192, 8192, 0)),
            p("bottom", "下", Int(-8192, 8192, 0)),
            p("cx", "幅（相対でない時）", Int(0, 8192, 0)),
            p("cy", "高さ（相対でない時）", Int(0, 8192, 0)),
        ],
        "scale_filter" => vec![
            p("sampling", "スケールフィルタ", Choice(SAMPLING, "bicubic")),
            p(
                "resolution",
                "解像度（例 1280x720、None で無効）",
                Choice(
                    &[
                        ("None", "なし"),
                        ("1920x1080", "1920x1080"),
                        ("1280x720", "1280x720"),
                        ("854x480", "854x480"),
                        ("640x360", "640x360"),
                    ],
                    "None",
                ),
            ),
        ],
        "scroll_filter" => vec![
            p("speed_x", "水平速度", Float(-500.0, 500.0, 0.0)),
            p("speed_y", "垂直速度", Float(-500.0, 500.0, 0.0)),
            p("loop", "ループ", Bool(true)),
            p("limit_size", "サイズを制限", Bool(false)),
            p("cx", "幅", Int(1, 8192, 100)),
            p("cy", "高さ", Int(1, 8192, 100)),
        ],
        "sharpness_filter_v2" => vec![p("sharpness", "シャープネス", Float(0.0, 1.0, 0.08))],
        "clut_filter" => vec![
            p("image_path", "パス (.png / .cube)", File),
            p("clut_amount", "量", Float(0.0, 1.0, 1.0)),
        ],
        "nv_blur_filter" | "nv_background_blur_filter" => {
            vec![p("intensity", "ぼかしの強さ", Float(0.0, 1.0, 0.5))]
        }
        "nvidia_audiofx_filter" => vec![
            p("method", "方式", Choice(NVAFX_METHODS, "denoiser")),
            p("intensity", "抑制強度", Float(0.0, 1.0, 1.0)),
            p("vad", "音声最適化", Bool(true)),
        ],
        "nv_greenscreen_filter" => vec![
            p("mode", "モード", IntChoice(NV_MODES, 0)),
            p("threshold", "閾値", Float(0.0, 1.0, 1.0)),
            p("processing_interval", "処理間隔 (フレーム)", Int(1, 4, 1)),
        ],
        "hdr_tonemap_filter" => vec![
            p("transform", "変換", IntChoice(TONEMAPS, 0)),
            p(
                "sdr_white_level_nits",
                "SDR ホワイトレベル (nits)",
                Int(80, 480, 300),
            ),
            p(
                "hdr_input_maximum_nits",
                "HDR 入力最大 (nits)",
                Int(5, 10000, 4000),
            ),
            p(
                "hdr_output_maximum_nits",
                "HDR 出力最大 (nits)",
                Int(5, 10000, 1000),
            ),
            p(
                "sdr_input_maximum_nits",
                "SDR 入力最大 (nits)",
                Int(5, 10000, 1000),
            ),
            p(
                "sdr_output_maximum_nits",
                "SDR 出力最大 (nits)",
                Int(5, 10000, 300),
            ),
        ],
        "gpu_delay" => vec![p("delay_ms", "遅延 (ミリ秒)", Int(0, 500, 0))],
        "async_delay_filter" => vec![p("delay_ms", "遅延 (ミリ秒)", Int(0, 20000, 0))],
        "mask_filter_v2" => vec![
            p(
                "type",
                "種類",
                Choice(MASK_TYPES, "mask_color_filter.effect"),
            ),
            p("image_path", "パス", File),
            p("color", "色", Color(0x00FFFFFF, false)),
            p("opacity", "不透明度", Float(0.0, 1.0, 1.0)),
        ],
        // transitions
        "slide_transition" => vec![p("direction", "方向", Choice(DIRS, "left"))],
        "swipe_transition" => vec![
            p("direction", "方向", Choice(DIRS, "left")),
            p("swipe_in", "スワイプイン", Bool(false)),
        ],
        "fade_to_color_transition" => {
            vec![
                p("color", "色", Color(0xFF000000, true)),
                p("switch_point", "切替点 (%)", Int(0, 100, 50)),
            ]
        }
        "wipe_transition" => vec![
            p(
                "luma_image",
                "ワイプの種類",
                Choice(LUMA_IMAGES, "linear-h.png"),
            ),
            p("luma_softness", "柔らかさ", Float(0.0, 1.0, 0.03)),
            p("luma_invert", "反転", Bool(false)),
        ],
        "obs_stinger_transition" => vec![
            p("path", "動画ファイル", File),
            p(
                "transition_point",
                "トランジションポイント (ミリ秒)",
                Int(0, 120_000, 0),
            ),
            p("track_matte_enabled", "トラックマットを使用", Bool(false)),
            p(
                "track_matte_layout",
                "レイアウト",
                IntChoice(MATTE_LAYOUTS, 0),
            ),
            p(
                "track_matte_path",
                "トラックマット動画ファイル（別ファイル時）",
                File,
            ),
            p("invert_matte", "マットを反転", Bool(false)),
        ],
        _ => vec![],
    }
}

pub const TRANSITIONS: &[(&str, &str)] = &[
    ("fade_transition", "フェード"),
    ("cut_transition", "カット"),
    ("swipe_transition", "スワイプ"),
    ("slide_transition", "スライド"),
    ("fade_to_color_transition", "色へフェード"),
    ("wipe_transition", "ルマワイプ"),
    ("obs_stinger_transition", "スティンガー"),
];

fn color32(v: u32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        (v & 0xff) as u8,
        (v >> 8 & 0xff) as u8,
        (v >> 16 & 0xff) as u8,
        (v >> 24) as u8,
    )
}
fn obs_color(c: Color32, alpha: bool) -> i64 {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    let a = if alpha { a } else { 0 };
    ((a as u32) << 24 | (b as u32) << 16 | (g as u32) << 8 | r as u32) as i64
}

/// Draw editors for `params`; returns true if anything changed.
pub fn edit(
    ui: &mut egui::Ui,
    id_salt: &str,
    params: &[Param],
    s: &mut Map<String, Value>,
) -> bool {
    let mut changed = false;
    egui::Grid::new(id_salt)
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            for prm in params {
                ui.label(prm.label);
                match prm.kind {
                    Kind::Float(lo, hi, d) => {
                        let mut v = s.get(prm.key).and_then(|v| v.as_f64()).unwrap_or(d);
                        if ui.add(egui::Slider::new(&mut v, lo..=hi)).changed() {
                            s.insert(prm.key.into(), v.into());
                            changed = true;
                        }
                    }
                    Kind::Int(lo, hi, d) => {
                        let mut v = s.get(prm.key).and_then(|v| v.as_i64()).unwrap_or(d);
                        let w = if hi - lo > 2000 {
                            ui.add(egui::DragValue::new(&mut v).range(lo..=hi))
                        } else {
                            ui.add(egui::Slider::new(&mut v, lo..=hi))
                        };
                        if w.changed() {
                            s.insert(prm.key.into(), v.into());
                            changed = true;
                        }
                    }
                    Kind::Bool(d) => {
                        let mut v = s.get(prm.key).and_then(|v| v.as_bool()).unwrap_or(d);
                        if ui.checkbox(&mut v, "").changed() {
                            s.insert(prm.key.into(), v.into());
                            changed = true;
                        }
                    }
                    Kind::Color(d, alpha) => {
                        let mut c = color32(
                            s.get(prm.key).and_then(|v| v.as_i64()).unwrap_or(d as i64) as u32,
                        );
                        if !alpha {
                            c = Color32::from_rgb(c.r(), c.g(), c.b());
                        }
                        if ui.color_edit_button_srgba(&mut c).changed() {
                            s.insert(prm.key.into(), obs_color(c, alpha).into());
                            changed = true;
                        }
                    }
                    Kind::Choice(opts, d) => {
                        let cur = s
                            .get(prm.key)
                            .and_then(|v| v.as_str())
                            .unwrap_or(d)
                            .to_string();
                        let label = opts
                            .iter()
                            .find(|(k, _)| *k == cur)
                            .map(|(_, l)| l.to_string())
                            .unwrap_or(cur.clone());
                        egui::ComboBox::from_id_salt((id_salt, prm.key))
                            .selected_text(label)
                            .show_ui(ui, |ui| {
                                for (k, l) in opts {
                                    if ui.selectable_label(cur == *k, *l).clicked() {
                                        s.insert(prm.key.into(), (*k).into());
                                        changed = true;
                                    }
                                }
                            });
                    }
                    Kind::IntChoice(opts, d) => {
                        let cur = s.get(prm.key).and_then(|v| v.as_i64()).unwrap_or(d);
                        let label = opts
                            .iter()
                            .find(|(k, _)| *k == cur)
                            .map(|(_, l)| *l)
                            .unwrap_or("");
                        egui::ComboBox::from_id_salt((id_salt, prm.key))
                            .selected_text(label)
                            .show_ui(ui, |ui| {
                                for (k, l) in opts.iter() {
                                    if ui.selectable_label(cur == *k, *l).clicked() {
                                        s.insert(prm.key.into(), (*k).into());
                                        changed = true;
                                    }
                                }
                            });
                    }
                    Kind::File => {
                        let mut v = s
                            .get(prm.key)
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        ui.horizontal(|ui| {
                            if ui
                                .add(egui::TextEdit::singleline(&mut v).desired_width(200.0))
                                .changed()
                            {
                                s.insert(prm.key.into(), v.clone().into());
                                changed = true;
                            }
                            if ui.button("参照").clicked() {
                                let d = rfd::FileDialog::new();
                                let d_lut =
                                    || rfd::FileDialog::new().add_filter("LUT", &["png", "cube"]);
                                let d = if prm.key == "image_path" && prm.label.contains(".cube") {
                                    d_lut()
                                } else if prm.key == "path" {
                                    d.add_filter("動画", &["webm", "mov", "mp4", "mkv", "avi"])
                                } else {
                                    d.add_filter(
                                        "画像",
                                        &["png", "jpg", "jpeg", "bmp", "gif", "webp", "tga"],
                                    )
                                };
                                if let Some(f) =
                                    d.add_filter("すべてのファイル", &["*"]).pick_file()
                                {
                                    s.insert(prm.key.into(), f.display().to_string().into());
                                    changed = true;
                                }
                            }
                        });
                    }
                }
                ui.end_row();
            }
        });
    changed
}
