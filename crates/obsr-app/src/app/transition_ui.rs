//! Transition property pages (plugins/obs-transitions get_properties).

use super::propview::P;

const VIDEO: &[&str] = &["mp4", "ts", "mov", "wmv", "flv", "mkv", "avi", "gif", "webm"];

const DIRS: &[(&str, &str)] = &[("left", "左"), ("right", "右"), ("up", "上"), ("down", "下")];

const LUMA: &[(&str, &str)] = &[
    ("barndoor-botleft.png", "左下ドア"),
    ("barndoor-h.png", "水平ドア"),
    ("barndoor-topleft.png", "左上ドア"),
    ("barndoor-v.png", "垂直ドア"),
    ("blinds-h.png", "水平ブラインド"),
    ("box-botleft.png", "左下ボックス"),
    ("box-botright.png", "右下ボックス"),
    ("box-topleft.png", "左上ボックス"),
    ("box-topright.png", "右上ボックス"),
    ("burst.png", "バースト"),
    ("checkerboard-small.png", "チェッカーボード小"),
    ("circles.png", "円"),
    ("clock.png", "時計"),
    ("cloud.png", "雲"),
    ("curtain.png", "カーテン"),
    ("fan.png", "ファン"),
    ("fractal.png", "フラクタル"),
    ("iris.png", "虹彩"),
    ("linear-h.png", "水平線形"),
    ("linear-topleft.png", "左上線形"),
    ("linear-topright.png", "右上線形"),
    ("linear-v.png", "垂直線形"),
    ("parallel-zigzag-h.png", "並列水平ジグザグ"),
    ("parallel-zigzag-v.png", "並列垂直ジグザグ"),
    ("sinus9.png", "洞 9"),
    ("spiral.png", "螺旋"),
    ("square.png", "四角"),
    ("squares.png", "複数四角"),
    ("stripes.png", "ストライプ"),
    ("strips-h.png", "水平ストライプ"),
    ("strips-v.png", "垂直ストライプ"),
    ("watercolor.png", "水彩"),
    ("zigzag-h.png", "水平ジグザグ"),
    ("zigzag-v.png", "垂直ジグザグ"),
];

pub fn props(id: &str) -> &'static [P] {
    match id {
        "swipe_transition" => &[P::Choice("direction", "方向", DIRS, "left"), P::Bool("swipe_in", "スワイプイン", false)],
        "slide_transition" => &[P::Choice("direction", "方向", DIRS, "left")],
        "fade_to_color_transition" => &[
            P::Color("color", "色", 0xFF000000),
            P::Int("switch_point", "ピークカラーポイント", 0, 100, 50),
        ],
        "wipe_transition" => &[
            P::Choice("luma_image", "画像", LUMA, "linear-h.png"),
            P::Num("luma_softness", "柔らかさ", 0.0, 1.0, 0.03, 0.05),
            P::Bool("luma_invert", "反転", false),
        ],
        "obs_stinger_transition" => &[
            P::File("path", "動画ファイル", "動画ファイル", VIDEO),
            P::IChoice("tp_type", "トランジションポイントの種類", &[(0, "時間"), (1, "フレーム")], 0),
            P::Bool("hw_decode", "利用可能な場合はハードウェアデコードを使用する", true),
            P::Bool("preload", "ビデオをRAMにプリロードする", false),
            P::Spin("transition_point", "トランジションポイント (ms)", 0, 120000, 0),
            P::Spin("transition_point", "トランジションポイント (フレーム)", 0, 120000, 0),
            P::Group(
                "track_matte_enabled",
                "トラックマットを使用する",
                &[
                    P::IChoice(
                        "track_matte_layout",
                        "マットレイアウト",
                        &[
                            (0, "同じファイルを並べて表示 (左側がスティンガー、右側がトラックマット)"),
                            (1, "同じファイル、積み重ね (上にスティンガー、下にトラックマット)"),
                            (3, "マスクのみ"),
                        ],
                        0,
                    ),
                    P::Bool("invert_matte", "マットカラーを反転", false),
                ],
            ),
            P::Bool("enable_monitoring", "音声モニタリング", false),
            P::IChoice(
                "audio_fade_style",
                "オーディオフェードスタイル",
                &[(0, "トランジションポイントまでフェードアウトしてからフェードイン"), (1, "クロスフェード")],
                0,
            ),
        ],
        _ => &[],
    }
}

/// Draw the page of one transition.
pub fn page(ui: &mut eframe::egui::Ui, id: &str, s: &mut serde_json::Map<String, serde_json::Value>) {
    let frames = s.get("tp_type").and_then(|v| v.as_i64()).unwrap_or(0) == 1;
    // the point is one property whose label / suffix follows the type
    for p in props(id) {
        if let P::Spin("transition_point", l, ..) = p {
            if l.ends_with("(フレーム)") != frames {
                continue;
            }
        }
        super::propview::page(ui, std::slice::from_ref(p), s, &|_, _| true);
    }
}
