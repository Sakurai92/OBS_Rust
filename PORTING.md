# OBS Studio → Rust 移植表

元にしたOBS: obs-studio `6b65810`（2026-11-28時点のmaster）。対象OS: Windows 10/11。
記号: ✅ 移植済み / 🟡 一部移植・代替実装 / ⬜ 未着手 / ➖ 対象外（Windows以外専用）

## libobs（コア）

| OBS側 | Rust側 | 状態 | メモ |
|---|---|---|---|
| obs-scene.c（変換・バウンディングボックス・切り取り・ヒットテスト） | `obsr-core/scene.rs` | ✅ | `update_item_transform` / `calculate_bounds_data` を移植。グループの再サイズは未対応 |
| obs-scene.c（入れ子シーン） | `obsr-win/engine.rs` | ✅ | 深さ8まで |
| obs-scene.c（グループ） | — | 🟡 | 読み込み・描画のみ。グループ化/解除の操作は未対応 |
| media-io/video-io.c | `obsr-core/video_io.rs` | ✅ | **省メモリ**: 生フレームキャッシュを使う時だけ確保 |
| media-io/audio-io.c, obs-audio.c | `obsr-core/audio.rs` | 🟡 | ミックス・トラック・遅延開始は移植。適応バッファリングは簡略化 |
| obs-audio-controls.c（フェーダー曲線・dB） | `obsr-core/audio.rs` | ✅ | 3次 / IEC / 対数 |
| obs-source.c（音量・ミュート・バランス・同期オフセット・トラック） | `obsr-core/audio.rs` | ✅ | **省メモリ**: ソースごとの出力バッファを1本化（192KB→8KB） |
| obs-source.c（モニタリング） | — | ⬜ | |
| obs-source.c（プッシュ・トゥ・トーク/ミュート） | `obsr-core/hotkey.rs` | ✅ | 遅延（ms）も移植 |
| obs-source-deinterlace.c | — | ⬜ | |
| obs-source-transition.c | `obsr-core/transition.rs`, `engine.rs` | 🟡 | **省メモリ**: 両シーンを中間テクスチャなしで直接描画 |
| obs-video.c（描画ループ・NV12変換・ダウンロード） | `obsr-win/compositor.rs`, `engine.rs` | ✅ | **省メモリ**: ステージング面は録画/配信中のみ |
| obs-video-gpu-encode.c（テクスチャエンコード） | — | ⬜ | フェーズ2でNVENC直結にする |
| obs-data.c / シーンコレクションJSON | `obsr-core/collection.rs` | ✅ | OBSのJSONをそのまま読み書き。未知のキーも保持 |
| util/config-file.c（basic.ini） | `obsr-core/profile.rs` | 🟡 | 出力/映像/音声の主要キー |
| obs-hotkey.c | `obsr-core/hotkey.rs`, `obsr-win/hotkeys.rs` | 🟡 | 読み込み・グローバル検出・動作は移植。設定画面での割り当て編集は未対応 |
| obs-output.c / obs-encoder.c | `obsr-win/ffmpeg_out.rs` | 🟡 | フェーズ1はffmpeg.exe経由 |
| obs-output-delay.c（配信遅延） | — | ⬜ | |
| obs-canvas.c / obs-view.c（複数キャンバス） | — | ⬜ | |
| obs-properties.c（汎用プロパティUI） | — | ⬜ | 現在はソース種類ごとに手書き |
| obs-module.c（プラグイン読み込み） | — | ⬜ | |
| libobs-d3d11 | `obsr-win/d3d.rs`, `compositor.rs` | 🟡 | 必要な部分のみ |
| libobs-winrt | `obsr-win/capture.rs` | ✅ | WGC |
| libobs-opengl / libobs-metal | — | ➖ | |

## プラグイン

| プラグイン | 状態 | メモ |
|---|---|---|
| win-capture: 画面キャプチャ（WGC） | ✅ | OBSの`monitor_id`（デバイスパス）照合は簡略。合わなければプライマリ |
| win-capture: 画面キャプチャ（DXGI複製） | ⬜ | |
| win-capture: ウィンドウキャプチャ（WGC） | ✅ | `title:class:exe` 形式で互換 |
| win-capture: ウィンドウキャプチャ（BitBlt） | ⬜ | |
| win-capture: ゲームキャプチャ（フック） | 🟡 | いまはウィンドウキャプチャで代替 |
| win-wasapi: 音声入力/出力キャプチャ | ✅ | リサンプラ付き |
| win-wasapi: アプリケーション音声キャプチャ | ⬜ | |
| win-dshow: 映像キャプチャデバイス（キャプボ/カメラ） | ⬜ | 次の優先候補 |
| win-asio | ⬜ | |
| image-source: 画像 / 画像スライドショー / 色ソース | 🟡 | WICで読み込み。GIFアニメは1フレーム目のみ、スライドショーの切替効果は未対応 |
| obs-text（GDI+テキスト） / text-freetype2 | ⬜ | |
| obs-ffmpeg: メディアソース | ⬜ | |
| obs-ffmpeg: 録画（ffmpeg-mux） | 🟡 | ffmpeg.exe で代替 |
| obs-ffmpeg: リプレイバッファ | ⬜ | |
| obs-nvenc | 🟡 | ffmpeg の h264/hevc/av1_nvenc で代替 |
| obs-qsv11 | 🟡 | ffmpeg の h264_qsv で代替 |
| AMF（obs-ffmpeg内） | 🟡 | ffmpeg の h264_amf で代替 |
| obs-x264 | 🟡 | ffmpeg の libx264 で代替 |
| obs-outputs: RTMP/RTMPS | 🟡 | ffmpeg の flv 出力で代替 |
| obs-outputs: SRT/RIST（obs-ffmpeg） | 🟡 | SRTは ffmpeg 経由 |
| obs-webrtc（WHIP） | ⬜ | |
| rtmp-services（サービス一覧） | ⬜ | 現在はサーバーURL直接入力 |
| obs-filters（映像）: crop / color / color_key / chroma_key / luma_key / sharpness / scroll | ✅ | `obsr-core/video_filters.rs`。**省メモリ**: 1パスのシェーダーにまとめ、フィルタごとのテクスチャなし |
| obs-filters（映像）: scale / mask / clut / gpu_delay / hdr_tonemap / sdr_on_hdr / render_delay | ⬜ | 設定はJSONに保持される |
| obs-filters（音声）: gain / noise_gate / compressor / upward_compressor / expander / limiter / invert_polarity / basic_eq / async_delay | ✅ | `obsr-core/audio_filters.rs`。サイドチェーンは未対応 |
| obs-filters（音声）: noise_suppress（RNNoise / Speex / NVIDIA） | ⬜ | モデル・SDKが必要 |
| nv-filters（NVIDIA背景除去など） | ⬜ | |
| obs-transitions: fade / cut | ✅ | |
| obs-transitions: swipe / slide / fade_to_color | ✅ | |
| obs-transitions: wipe（ルマ） / stinger | ⬜ | フェードで代替 |
| obs-browser（CEF） | ⬜ | メモリ最大の部品。軽量化方針を検討 |
| obs-websocket | ⬜ | |
| obs-vst / obs-vst3 | ⬜ | |
| frontend-tools（自動シーン切替・出力タイマー・スクリプト） | ⬜ | |
| decklink / aja | ⬜ | |
| 仮想カメラ（win-dshow内） | ⬜ | |
| linux-* / mac-* / coreaudio-encoder / oss-audio / sndio | ➖ | |

## フロントエンド（Qt → egui）

| 機能 | 状態 |
|---|---|
| メイン画面（プレビュー＋シーン/ソース/音声ミキサー/トランジション/コントロール） | ✅ |
| プレビュー上の選択・ドラッグ移動・矢印キー移動 | ✅ |
| プレビュー上の拡大縮小・回転・切り取りハンドル | ⬜ |
| 変換メニュー（リセット/画面に合わせる/引き伸ばす/中央/回転/反転） | ✅ |
| 変換の編集ダイアログ | ⬜ |
| ソースのプロパティ（対応ソースのみ） | ✅ |
| フィルター画面 | ✅ 移植済みフィルタのプロパティ付き |
| 詳細オーディオプロパティ | 🟡 同期オフセットのみ |
| 設定（配信/出力/映像） | 🟡 主要項目のみ |
| 設定（一般/音声/ホットキー/アクセシビリティ/詳細） | ⬜ |
| スタジオモード | ⬜ |
| マルチビュー / プロジェクター | ⬜ |
| シーンコレクション・プロファイルの切替/複製 | ⬜（初回起動時にOBSから自動取り込み） |
| 統計ドック・ログビューア | 🟡 ステータスバーのみ |
| 自動構成ウィザード / アップデータ / テーマ | ⬜ |

## メモリ削減の方針

1. 使っていないバッファは確保しない（生フレームキャッシュ、ステージング面、未使用音声トラック）
2. 同じデータを複製しない（ソースごとの6ミックス分バッファを1本に）
3. Qt の代わりに egui（即時モードで部品オブジェクトを持たない）
4. フェーズ2: NVENC にGPUテクスチャを直接渡し、CPUへの読み戻しをなくす
