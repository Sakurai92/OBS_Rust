//! Filters window (frontend/dialogs/OBSBasicFilters.cpp) with property
//! pages generated from the same keys/defaults as obs-filters' get_properties.

use super::App;
use eframe::egui::{self, Color32};
use obsr_core::source::Filter;
use obsr_core::SceneCollection;
use serde_json::{Map, Value};

#[derive(Clone, Copy)]
enum P {
    /// key, label, min, max, default, step
    Num(&'static str, &'static str, f64, f64, f64, f64),
    Int(&'static str, &'static str, i64, i64, i64),
    Bool(&'static str, &'static str, bool),
    /// 0xAABBGGRR
    Color(&'static str, &'static str, i64),
    Choice(
        &'static str,
        &'static str,
        &'static [(&'static str, &'static str)],
        &'static str,
    ),
    /// key, label (image file path)
    Path(&'static str, &'static str),
    /// integer list: key, label, options, default
    IChoice(&'static str, &'static str, &'static [(i64, &'static str)], i64),
    /// editable list: key, label, suggestions, default
    Combo(&'static str, &'static str, &'static [&'static str], &'static str),
    /// OBS_TEXT_INFO
    Info(&'static str),
}

pub struct Spec {
    pub id: &'static str,
    pub label: &'static str,
    pub audio: bool,
    props: &'static [P],
}

const KEY_TYPES: &[(&str, &str)] = &[
    ("green", "緑"),
    ("blue", "青"),
    ("magenta", "マゼンタ"),
    ("custom", "カスタム色"),
];

pub const SPECS: &[Spec] = &[
    Spec {
        id: "gain_filter",
        label: "ゲイン",
        audio: true,
        props: &[P::Num("db", "ゲイン (dB)", -30.0, 30.0, 0.0, 0.1)],
    },
    Spec {
        id: "noise_gate_filter",
        label: "ノイズゲート",
        audio: true,
        props: &[
            P::Num("close_threshold", "閉鎖しきい値 (dB)", -96.0, 0.0, -32.0, 1.0),
            P::Num("open_threshold", "開放しきい値 (dB)", -96.0, 0.0, -26.0, 1.0),
            P::Int("attack_time", "動作開始時間 (ms)", 0, 10000, 25),
            P::Int("hold_time", "保持時間 (ms)", 0, 10000, 200),
            P::Int("release_time", "解除時間 (ms)", 0, 10000, 150),
        ],
    },
    Spec {
        id: "compressor_filter",
        label: "コンプレッサー",
        audio: true,
        props: &[
            P::Num("ratio", "比率 (:1)", 1.0, 32.0, 10.0, 0.5),
            P::Num("threshold", "しきい値 (dB)", -60.0, 0.0, -18.0, 0.1),
            P::Int("attack_time", "アタックタイム (ms)", 1, 500, 6),
            P::Int("release_time", "リリースタイム (ms)", 1, 1000, 60),
            P::Num("output_gain", "出力ゲイン (dB)", -32.0, 32.0, 0.0, 0.1),
        ],
    },
    Spec {
        id: "limiter_filter",
        label: "リミッター",
        audio: true,
        props: &[
            P::Num("threshold", "しきい値 (dB)", -60.0, 0.0, -6.0, 0.1),
            P::Int("release_time", "リリースタイム (ms)", 1, 1000, 60),
        ],
    },
    Spec {
        id: "expander_filter",
        label: "エキスパンダー",
        audio: true,
        props: &[
            P::Choice(
                "presets",
                "プリセット",
                &[("expander", "エキスパンダー"), ("gate", "ゲート")],
                "expander",
            ),
            P::Num("ratio", "比率 (:1)", 1.0, 20.0, 2.0, 0.1),
            P::Num("threshold", "しきい値 (dB)", -60.0, 0.0, -40.0, 0.1),
            P::Int("attack_time", "アタックタイム (ms)", 1, 100, 10),
            P::Int("release_time", "リリースタイム (ms)", 1, 1000, 50),
            P::Num("output_gain", "出力ゲイン (dB)", -32.0, 32.0, 0.0, 0.1),
            P::Choice(
                "detector",
                "検出",
                &[("RMS", "RMS"), ("peak", "ピーク")],
                "RMS",
            ),
        ],
    },
    Spec {
        id: "upward_compressor_filter",
        label: "アップワードコンプレッサー",
        audio: true,
        props: &[
            P::Num("ratio", "比率 (:1)", 0.0, 1.0, 0.5, 0.01),
            P::Num("threshold", "しきい値 (dB)", -60.0, 0.0, -20.0, 0.1),
            P::Int("attack_time", "アタックタイム (ms)", 1, 100, 10),
            P::Int("release_time", "リリースタイム (ms)", 1, 1000, 50),
            P::Num("output_gain", "出力ゲイン (dB)", -32.0, 32.0, 0.0, 0.1),
            P::Num("knee_width", "ニー (Knee) (dB)", 0.0, 20.0, 10.0, 1.0),
        ],
    },
    Spec {
        id: "basic_eq_filter",
        label: "3バンドイコライザー",
        audio: true,
        props: &[
            P::Num("low", "低 (dB)", -20.0, 20.0, 0.0, 0.1),
            P::Num("mid", "中 (dB)", -20.0, 20.0, 0.0, 0.1),
            P::Num("high", "高 (dB)", -20.0, 20.0, 0.0, 0.1),
        ],
    },
    Spec {
        id: "invert_polarity_filter",
        label: "極性を反転する",
        audio: true,
        props: &[],
    },
    Spec {
        id: "noise_suppress_filter_v2",
        label: "ノイズ抑制",
        audio: true,
        props: &[
            P::Choice(
                "method",
                "方式",
                &[
                    ("speex", "Speex (CPU使用率低め、低品質)"),
                    ("rnnoise", "RNNoise (高品質、CPU使用率高め)"),
                    ("denoiser", "NVIDIA ノイズ除去"),
                    ("dereverb", "NVIDIA 室内エコー除去"),
                    ("dereverb_denoiser", "NVIDIA ノイズ除去 + 室内エコー除去"),
                ],
                "rnnoise",
            ),
            P::Int("suppress_level", "抑制レベル (dB)", -60, 0, -30),
            P::Num("intensity", "抑制強度", 0.0, 1.0, 1.0, 0.01),
        ],
    },
    Spec {
        id: "async_delay_filter",
        label: "映像の遅延 (非同期)",
        audio: true,
        props: &[P::Int("delay_ms", "遅延時間 (ms)", 0, 20000, 0)],
    },
    Spec {
        id: "color_filter_v2",
        label: "色補正",
        audio: false,
        props: &[
            P::Num("gamma", "ガンマ", -3.0, 3.0, 0.0, 0.01),
            P::Num("contrast", "コントラスト", -4.0, 4.0, 0.0, 0.01),
            P::Num("brightness", "輝度", -1.0, 1.0, 0.0, 0.0001),
            P::Num("saturation", "彩度", -1.0, 5.0, 0.0, 0.01),
            P::Num("hue_shift", "色相シフト", -180.0, 180.0, 0.0, 0.01),
            P::Num("opacity", "不透明度", 0.0, 1.0, 1.0, 0.0001),
            P::Color("color_multiply", "色の乗算", 0x00FFFFFF),
            P::Color("color_add", "色の加算", 0x00000000),
        ],
    },
    Spec {
        id: "chroma_key_filter_v2",
        label: "クロマキー",
        audio: false,
        props: &[
            P::Choice("key_color_type", "色キーの種類", KEY_TYPES, "green"),
            P::Color("key_color", "キーの色", 0x00FF00),
            P::Int("similarity", "類似性 (1-1000)", 1, 1000, 400),
            P::Int("smoothness", "滑らかさ (1-1000)", 1, 1000, 80),
            P::Int("spill", "キーカラー流出低減 (1-1000)", 1, 1000, 100),
            P::Num("opacity", "不透明度", 0.0, 1.0, 1.0, 0.0001),
        ],
    },
    Spec {
        id: "color_key_filter_v2",
        label: "カラーキー",
        audio: false,
        props: &[
            P::Choice(
                "key_color_type",
                "色キーの種類",
                &[
                    ("green", "緑"),
                    ("blue", "青"),
                    ("red", "赤"),
                    ("magenta", "マゼンタ"),
                    ("custom", "カスタム色"),
                ],
                "green",
            ),
            P::Color("key_color", "キーの色", 0x00FF00),
            P::Int("similarity", "類似性 (1-1000)", 1, 1000, 80),
            P::Int("smoothness", "滑らかさ (1-1000)", 1, 1000, 50),
            P::Num("opacity", "不透明度", 0.0, 1.0, 1.0, 0.0001),
        ],
    },
    Spec {
        id: "luma_key_filter_v2",
        label: "ルミナンスキー",
        audio: false,
        props: &[
            P::Num("luma_max", "最大輝度", 0.0, 1.0, 1.0, 0.0001),
            P::Num("luma_max_smooth", "最大輝度グラデーション", 0.0, 1.0, 0.0, 0.0001),
            P::Num("luma_min", "最小輝度", 0.0, 1.0, 0.0, 0.0001),
            P::Num("luma_min_smooth", "最小輝度グラデーション", 0.0, 1.0, 0.0, 0.0001),
        ],
    },
    Spec {
        id: "sharpness_filter_v2",
        label: "シャープ",
        audio: false,
        props: &[P::Num("sharpness", "シャープネス", 0.0, 1.0, 0.08, 0.0001)],
    },
    Spec {
        id: "scroll_filter",
        label: "スクロール",
        audio: false,
        props: &[
            P::Num("speed_x", "水平速度", -500.0, 500.0, 0.0, 1.0),
            P::Num("speed_y", "垂直速度", -500.0, 500.0, 0.0, 1.0),
            P::Bool("limit_cx", "幅を制限する", false),
            P::Int("cx", "幅", 1, 8192, 100),
            P::Bool("limit_cy", "高さを制限する", false),
            P::Int("cy", "高さ", 1, 8192, 100),
            P::Bool("loop", "ループ (繰り返し)", true),
        ],
    },
    Spec {
        id: "mask_filter_v2",
        label: "イメージ マスク/ブレンド",
        audio: false,
        props: &[
            P::Choice(
                "type",
                "種別",
                &[
                    ("mask_color_filter.effect", "アルファマスク (カラーチャンネル)"),
                    ("mask_alpha_filter.effect", "アルファマスク (アルファチャンネル)"),
                    ("blend_mul_filter.effect", "合成 (乗算)"),
                    ("blend_add_filter.effect", "合成 (加算)"),
                    ("blend_sub_filter.effect", "合成 (減算)"),
                ],
                "mask_color_filter.effect",
            ),
            P::Path("image_path", "パス"),
            P::Color("color", "色", 0xFFFFFFFF),
            P::Num("opacity", "不透明度", 0.0, 1.0, 1.0, 0.0001),
            P::Bool("stretch", "画像を拡大 (アスペクト比を破棄)", false),
        ],
    },
    Spec {
        id: "clut_filter",
        label: "LUT を適用",
        audio: false,
        props: &[
            P::Path("image_path", "パス"),
            P::Num("clut_amount", "量", 0.0, 1.0, 1.0, 0.01),
        ],
    },
    Spec {
        id: "scale_filter",
        label: "スケーリング/アスペクト比",
        audio: false,
        props: &[
            P::Choice(
                "sampling",
                "スケールフィルタ",
                &[
                    ("point", "ポイント"),
                    ("bilinear", "バイリニア"),
                    ("bicubic", "バイキュービック"),
                    ("lanczos", "ランチョス"),
                    ("area", "エリア"),
                ],
                "bicubic",
            ),
            P::Combo(
                "resolution",
                "解像度",
                &[
                    "未設定", "基本 (キャンバス) 解像度", "16:9", "16:10", "4:3", "1:1",
                    "1920x1080", "1600x900", "1280x720", "1024x768", "960x540", "800x600",
                    "640x480", "640x360", "320x240",
                ],
                "未設定",
            ),
            P::Bool("undistort", "超広角からスケーリングするときに画像の中心を歪めない", false),
        ],
    },
    Spec {
        id: "vst_filter",
        label: "VST 2.x プラグイン",
        audio: true,
        props: &[],
    },
    Spec {
        id: "gpu_delay",
        label: "レンダリング遅延",
        audio: false,
        props: &[P::Int("delay_ms", "遅延時間 (ms)", 0, 500, 0)],
    },
    Spec {
        id: "hdr_tonemap_filter",
        label: "HDRトーンマッピング (上書き)",
        audio: false,
        props: &[
            P::Info("OBSは HDR から SDR への トーンマッピング を自動的に実行します。 このフィルタは特定のソースに対してさらなる制御が必要な場合にのみ使用してください。\nこのフィルタは SDRソース には影響しません。"),
            P::IChoice(
                "transform",
                "トーン変換",
                &[(0, "SDR: Reinhard"), (1, "HDR: Maxrgb"), (2, "SDR: Maxrgb")],
                0,
            ),
            P::Int("sdr_white_level_nits", "SDR ホワイトレベル (nits)", 80, 480, 300),
            P::Int("hdr_input_maximum_nits", "HDR 入力最大値 (nits)", 5, 10000, 4000),
            P::Int("hdr_output_maximum_nits", "HDR 出力最大値 (nits)", 5, 10000, 1000),
            P::Int("sdr_input_maximum_nits", "SDR 入力最大値 (nits)", 5, 10000, 1000),
            P::Int("sdr_output_maximum_nits", "SDR 出力最大値 (nits)", 5, 10000, 300),
        ],
    },
    Spec {
        id: "crop_filter",
        label: "クロップ/パッド",
        audio: false,
        props: &[
            P::Bool("relative", "相対的", true),
            P::Int("left", "左", 0, 8192, 0),
            P::Int("top", "上", 0, 8192, 0),
            P::Int("right", "右", 0, 8192, 0),
            P::Int("bottom", "下", 0, 8192, 0),
            P::Int("cx", "幅", 0, 8192, 0),
            P::Int("cy", "高さ", 0, 8192, 0),
        ],
    },
];

fn spec(id: &str) -> Option<&'static Spec> {
    // v1 ids load with the v2 page
    let id = match id {
        "color_filter" => "color_filter_v2",
        "chroma_key_filter" => "chroma_key_filter_v2",
        "color_key_filter" => "color_key_filter_v2",
        "luma_key_filter" => "luma_key_filter_v2",
        "sharpness_filter" => "sharpness_filter_v2",
        x => x,
    };
    SPECS.iter().find(|s| s.id == id)
}

fn filters_mut<'a>(c: &'a mut SceneCollection, name: &str) -> Option<&'a mut Vec<Filter>> {
    if c.sources.iter().any(|s| s.name == name) {
        return c.source_mut(name).map(|s| &mut s.filters);
    }
    c.global_audio
        .iter_mut()
        .find(|(_, s)| s.name == name)
        .map(|(_, s)| &mut s.filters)
}

fn key_of(p: &P) -> &'static str {
    match *p {
        P::Num(k, ..) | P::Int(k, ..) | P::Bool(k, ..) | P::Color(k, ..) | P::Choice(k, ..) => k,
        P::Path(k, _) | P::IChoice(k, ..) | P::Combo(k, ..) => k,
        P::Info(_) => "",
    }
}

/// The obs_property_set_modified_callback visibility rules of obs-filters.
fn visible(id: &str, k: &str, s: &Map<String, Value>) -> bool {
    let b = |k: &str, d: bool| s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
    let st = |k: &str, d: &str| s.get(k).and_then(|v| v.as_str()).unwrap_or(d).to_string();
    match (id, k) {
        ("chroma_key_filter_v2" | "chroma_key_filter" | "color_key_filter_v2" | "color_key_filter", "key_color") => {
            st("key_color_type", "green") == "custom"
        }
        ("crop_filter", "right" | "bottom") => b("relative", true),
        ("crop_filter", "cx" | "cy") => !b("relative", true),
        ("scroll_filter", "cx") => b("limit_cx", false),
        ("scroll_filter", "cy") => b("limit_cy", false),
        ("hdr_tonemap_filter", _) => {
            let t = s.get("transform").and_then(|v| v.as_i64()).unwrap_or(0);
            match k {
                "sdr_white_level_nits" | "hdr_input_maximum_nits" => t != 2,
                "hdr_output_maximum_nits" => t == 1,
                "sdr_input_maximum_nits" | "sdr_output_maximum_nits" => t == 2,
                _ => true,
            }
        }
        ("noise_suppress_filter_v2" | "noise_suppress_filter", "suppress_level") => st("method", "rnnoise") == "speex",
        ("noise_suppress_filter_v2" | "noise_suppress_filter", "intensity") => !matches!(st("method", "rnnoise").as_str(), "speex" | "rnnoise"),
        ("sdr_on_hdr_filter", "power") => st("gamma", "srgb") == "power",
        _ => true,
    }
}

fn props_ui(ui: &mut egui::Ui, id: &str, props: &[P], s: &mut Map<String, Value>) {
    for p in props {
        if !visible(id, key_of(p), s) {
            continue;
        }
        ui.horizontal(|ui| match *p {
            P::Info(t) => {
                ui.label(t);
            }
            P::IChoice(k, l, opts, d) => {
                let cur = s.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
                egui::ComboBox::from_label(l)
                    .selected_text(opts.iter().find(|o| o.0 == cur).map(|o| o.1).unwrap_or(""))
                    .show_ui(ui, |ui| {
                        for (v, lab) in opts {
                            if ui.selectable_label(cur == *v, *lab).clicked() {
                                s.insert(k.to_string(), (*v).into());
                            }
                        }
                    });
            }
            P::Combo(k, l, opts, d) => {
                ui.label(l);
                let mut v = s.get(k).and_then(|v| v.as_str()).unwrap_or(d).to_string();
                if ui.text_edit_singleline(&mut v).changed() {
                    s.insert(k.to_string(), v.clone().into());
                }
                egui::ComboBox::from_id_salt(k).selected_text("").width(20.0).show_ui(ui, |ui| {
                    for o in opts {
                        if ui.selectable_label(v == *o, *o).clicked() {
                            s.insert(k.to_string(), (*o).into());
                        }
                    }
                });
            }
            P::Num(k, l, min, max, d, step) => {
                ui.label(l);
                let mut v = s.get(k).and_then(|v| v.as_f64()).unwrap_or(d);
                if ui
                    .add(egui::Slider::new(&mut v, min..=max).step_by(step))
                    .changed()
                {
                    s.insert(k.into(), v.into());
                }
            }
            P::Int(k, l, min, max, d) => {
                ui.label(l);
                let mut v = s.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
                if ui.add(egui::Slider::new(&mut v, min..=max)).changed() {
                    s.insert(k.into(), v.into());
                }
            }
            P::Bool(k, l, d) => {
                let mut v = s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
                if ui.checkbox(&mut v, l).changed() {
                    s.insert(k.into(), v.into());
                }
            }
            P::Color(k, l, d) => {
                ui.label(l);
                let v = s.get(k).and_then(|v| v.as_i64()).unwrap_or(d) as u32;
                let mut c = Color32::from_rgb(
                    (v & 0xff) as u8,
                    (v >> 8 & 0xff) as u8,
                    (v >> 16 & 0xff) as u8,
                );
                if ui.color_edit_button_srgba(&mut c).changed() {
                    let [r, g, b, _] = c.to_srgba_unmultiplied();
                    let packed = (v & 0xFF00_0000) | (b as u32) << 16 | (g as u32) << 8 | r as u32;
                    s.insert(k.into(), (packed as i64).into());
                }
            }
            P::Choice(k, l, opts, d) => {
                let cur = s.get(k).and_then(|v| v.as_str()).unwrap_or(d).to_string();
                let label = opts
                    .iter()
                    .find(|(v, _)| *v == cur)
                    .map(|(_, l)| *l)
                    .unwrap_or(&cur);
                egui::ComboBox::from_label(l)
                    .selected_text(label.to_string())
                    .show_ui(ui, |ui| {
                        for (v, lab) in opts {
                            if ui.selectable_label(cur == *v, *lab).clicked() {
                                s.insert(k.to_string(), (*v).into());
                            }
                        }
                    });
            }
            P::Path(k, l) => {
                let mut v = s.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                ui.label(l);
                if ui.text_edit_singleline(&mut v).changed() {
                    s.insert(k.to_string(), v.clone().into());
                }
                if matches!(p, P::Path(..)) && ui.button("参照...").clicked() {
                    if let Some(f) = rfd::FileDialog::new()
                        .add_filter(
                            "画像",
                            &["png", "jpg", "jpeg", "bmp", "tga", "gif", "webp", "cube"],
                        )
                        .pick_file()
                    {
                        s.insert(k.to_string(), f.to_string_lossy().to_string().into());
                    }
                }
            }
        });
    }
}

impl App {
    pub(super) fn filters_window(&mut self, ctx: &egui::Context) {
        let Some((name, mut sel)) = self.filters_for.clone() else {
            return;
        };
        let (mut filters, has_audio, has_video) = {
            let c = self.engine.shared.collection.lock();
            let src = c.source(&name).or_else(|| {
                c.global_audio
                    .iter()
                    .find(|(_, s)| s.name == name)
                    .map(|(_, s)| s)
            });
            let Some(src) = src else {
                drop(c);
                self.filters_for = None;
                return;
            };
            (src.filters.clone(), src.has_audio(), src.has_video())
        };
        let audio_names: Vec<String> = {
            let c = self.engine.shared.collection.lock();
            c.sources
                .iter()
                .filter(|s| s.has_audio())
                .map(|s| s.name.clone())
                .chain(c.global_audio.iter().map(|(_, s)| s.name.clone()))
                .collect()
        };
        let src_name = name.clone();
        let mut vst_msg: Option<String> = None;
        let before = filters.clone();
        let mut open = true;
        // OBS shows the filtered source above the filter properties
        let preview = if has_video { self.source_view_tex(ctx, &name) } else { None };
        egui::Window::new(format!("'{name}' のフィルタ"))
            .open(&mut open)
            .default_width(640.0)
            .show(ctx, |ui| {
                ui.columns(2, |cols| {
                    let ui = &mut cols[0];
                    // OBS: "音声/映像フィルタ" (audio + async video) and "エフェクトフィルタ"
                    let is_av = |id: &str| {
                        id == "async_delay_filter" || SPECS.iter().any(|sp| sp.id == id && sp.audio)
                    };
                    let mut action: Option<(usize, i32)> = None;
                    for (av, title) in [(true, "音声/映像フィルタ"), (false, "エフェクトフィルタ")] {
                        if (av && !has_audio && !has_video) || (!av && !has_video) {
                            continue;
                        }
                        ui.strong(title);
                        let idx: Vec<usize> = (0..filters.len()).filter(|&i| is_av(&filters[i].id) == av).collect();
                        for (k, &i) in idx.iter().enumerate() {
                            let f = &mut filters[i];
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut f.enabled, "");
                                if ui.selectable_label(sel == i, &f.name).clicked() {
                                    sel = i;
                                }
                                if k > 0 && ui.small_button("▲").clicked() {
                                    action = Some((i, idx[k - 1] as i32 - i as i32));
                                }
                                if k + 1 < idx.len() && ui.small_button("▼").clicked() {
                                    action = Some((i, idx[k + 1] as i32 - i as i32));
                                }
                                if ui.small_button("🗑").clicked() {
                                    action = Some((i, 0));
                                }
                            });
                        }
                        ui.menu_button("＋ フィルタを追加", |ui| {
                            for sp in SPECS.iter().filter(|sp| {
                                is_av(sp.id) == av && ((sp.audio && has_audio) || (!sp.audio && has_video))
                            }) {
                                if ui.button(sp.label).clicked() {
                                    let mut n = sp.label.to_string();
                                    let mut k = 2;
                                    while filters.iter().any(|f| f.name == n) {
                                        n = format!("{} {k}", sp.label);
                                        k += 1;
                                    }
                                    filters.push(Filter {
                                        id: sp.id.into(),
                                        name: n,
                                        enabled: true,
                                        settings: Map::new(),
                                    });
                                    sel = filters.len() - 1;
                                    ui.close();
                                }
                            }
                        });
                        ui.add_space(6.0);
                    }
                    match action {
                        Some((i, 0)) => {
                            filters.remove(i);
                            sel = sel.min(filters.len().saturating_sub(1));
                        }
                        Some((i, d)) => {
                            let j = (i as i32 + d).clamp(0, filters.len() as i32 - 1) as usize;
                            filters.swap(i, j);
                            sel = j;
                        }
                        None => {}
                    }
                    let ui = &mut cols[1];
                    if let Some((t, sz)) = preview {
                        let w = ui.available_width();
                        let h = (w * sz.y / sz.x.max(1.0)).min(220.0);
                        let w = h * sz.x / sz.y.max(1.0);
                        ui.add(egui::Image::new((t, egui::vec2(w, h))));
                        ui.separator();
                    }
                    if let Some(f) = filters.get_mut(sel) {
                        ui.horizontal(|ui| {
                            ui.label("名前");
                            ui.text_edit_singleline(&mut f.name);
                        });
                        ui.separator();
                        match spec(&f.id) {
                            Some(sp) => {
                                let preset_before = f.settings.get("presets").and_then(|v| v.as_str()).unwrap_or("expander").to_string();
                                props_ui(ui, sp.id, sp.props, &mut f.settings);
                                // expander_update: switching preset clears the settings and
                                // applies that preset's defaults
                                let preset = f.settings.get("presets").and_then(|v| v.as_str()).unwrap_or("expander").to_string();
                                if f.id == "expander_filter" && preset != preset_before {
                                    let gate = preset == "gate";
                                    f.settings.clear();
                                    f.settings.insert("presets".into(), preset.into());
                                    f.settings.insert("ratio".into(), (if gate { 10.0 } else { 2.0 }).into());
                                    f.settings.insert("threshold".into(), (-40.0).into());
                                    f.settings.insert("attack_time".into(), 10.into());
                                    f.settings.insert("release_time".into(), (if gate { 125 } else { 50 }).into());
                                    f.settings.insert("output_gain".into(), 0.0.into());
                                    f.settings.insert("detector".into(), "RMS".into());
                                }
                                if f.id == "vst_filter" {
                                    let cur = f.settings.get("plugin_path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                    let label = std::path::Path::new(&cur)
                                        .file_stem()
                                        .map(|s| s.to_string_lossy().to_string())
                                        .unwrap_or_else(|| "（未選択）".into());
                                    egui::ComboBox::from_label("VST 2.x プラグイン")
                                        .selected_text(label)
                                        .width(260.0)
                                        .show_ui(ui, |ui| {
                                            for p in self.vst_plugins.get_or_insert_with(obsr_win::vst::find_plugins).iter() {
                                                let n = std::path::Path::new(p).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                                                if ui.selectable_label(*p == cur, n).on_hover_text(p).clicked() {
                                                    f.settings.insert("plugin_path".into(), p.clone().into());
                                                    f.settings.remove("chunk_data");
                                                }
                                            }
                                        });
                                    ui.horizontal(|ui| {
                                        if ui.button("参照...").clicked() {
                                            if let Some(p) = rfd::FileDialog::new().add_filter("VST", &["dll"]).pick_file() {
                                                f.settings.insert("plugin_path".into(), p.display().to_string().into());
                                                f.settings.remove("chunk_data");
                                            }
                                        }
                                        if ui.button("プラグインのインターフェースを開く").clicked()
                                            && !obsr_win::vst::open_editor(&cur)
                                        {
                                            vst_msg = Some("プラグインが読み込まれていないか、エディタがありません".to_string());
                                        }
                                    });
                                }
                                if f.id == "compressor_filter" {
                                    // sidechain/ducking source (compressor-filter.c)
                                    let cur = f
                                        .settings
                                        .get("sidechain_source")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("none")
                                        .to_string();
                                    egui::ComboBox::from_label("サイドチェイン/ダッキングソース")
                                        .selected_text(if cur == "none" { "未設定".to_string() } else { cur.clone() })
                                        .show_ui(ui, |ui| {
                                            if ui.selectable_label(cur == "none", "未設定").clicked() {
                                                f.settings.insert("sidechain_source".into(), "none".into());
                                            }
                                            for n in &audio_names {
                                                if *n != src_name && ui.selectable_label(cur == *n, n).clicked() {
                                                    f.settings.insert("sidechain_source".into(), n.clone().into());
                                                }
                                            }
                                        });
                                }
                                if ui.button("既定値").clicked() {
                                    f.settings.clear();
                                }
                            }
                            None => {
                                ui.colored_label(
                                    Color32::YELLOW,
                                    format!("フィルタ '{}' は未対応のため効果はありません。設定値は編集・保持できます。", f.id),
                                );
                                let mut k = String::new();
                                super::generic_settings_editor(ui, &mut f.settings, &mut k);
                            }
                        }
                    }
                });
            });
        if let Some(m) = vst_msg {
            self.msg(m);
        }
        if filters != before {
            let n = name.clone();
            self.with_coll(|c| {
                if let Some(v) = filters_mut(c, &n) {
                    *v = filters;
                }
            });
        }
        if open {
            self.filters_for = Some((name, sel));
        } else {
            self.filters_for = None;
            self.release_source_view(&name);
        }
    }
}
