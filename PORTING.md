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
| obs-source.c（モニタリング） | `obsr-core/audio.rs`, `obsr-win/wasapi.rs` | ✅ | モニターのみ／モニターと出力。**省メモリ**: 監視対象が無い時はデバイスを閉じる |
| obs-source.c（プッシュ・トゥ・トーク/ミュート） | — | ⬜ | |
| obs-source-deinterlace.c | — | ⬜ | |
| obs-source-transition.c | `engine.rs`, `compositor.rs` | ✅ | **省メモリ**: 遷移用キャンバス2枚は遷移中だけ確保 |
| obs-video.c（描画ループ・NV12変換・ダウンロード） | `obsr-win/compositor.rs`, `engine.rs` | ✅ | **省メモリ**: ステージング面は録画/配信中のみ |
| obs-video-gpu-encode.c（テクスチャエンコード） | `obsr-win/nvenc.rs`, `compositor.rs` | ✅ | **省メモリ**: NV12テクスチャに直接描画してNVENCへ。CPUへの読み戻し無し |
| obs-data.c / シーンコレクションJSON | `obsr-core/collection.rs` | ✅ | OBSのJSONをそのまま読み書き。未知のキーも保持 |
| util/config-file.c（basic.ini） | `obsr-core/profile.rs` | 🟡 | 出力/映像/音声の主要キー |
| obs-hotkey.c | `obsr-win/hotkeys.rs` | 🟡 | グローバルホットキー（録画/配信/リプレイ/保存/トランジション/シーン切替）。ソースごとのミュート等は未対応 |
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
| win-capture: ゲームキャプチャ（フック） | 🟡 | いまはウィンドウキャプチャ（WGC）で代替 |
| win-wasapi: 音声入力/出力キャプチャ | ✅ | リサンプラ付き |
| win-wasapi: アプリケーション音声キャプチャ | ✅ | プロセスループバック（Windows 10 2004以降）。子プロセスを含む |
| win-dshow: 映像キャプチャデバイス（キャプボ/カメラ） | 🟡 | Media Foundation で実装（映像のみ。音声は音声入力キャプチャで） |
| win-asio | ⬜ | |
| image-source: 画像 / 色ソース | ✅ | 画像は静止画（GIFは1枚目） |
| image-source: 画像スライドショー | ✅ | カット/フェード/スワイプ/スライド。**省メモリ**: 表示中と次の画像だけ読み込む（OBSは全画像を保持） |
| obs-text（GDI+テキスト） / text-freetype2 | ✅ | DirectWrite で描画（同じ設定キー）。輪郭は近似 |
| obs-ffmpeg: メディアソース | ✅ | ffmpeg.exe でデコード（映像BGRA＋音声）。再生/一時停止/停止/最初から、ループ、速度、URL入力。**省メモリ**: 最新フレーム1枚のみ保持 |
| obs-ffmpeg: 録画（ffmpeg-mux） | 🟡 | ffmpeg.exe で代替 |
| obs-ffmpeg: リプレイバッファ | ✅ | **省メモリ**: RAMではなく一時フォルダにセグメント保存 |
| obs-nvenc | ✅ | NVENC API 12 を直接使用（H.264/HEVC/AV1、テクスチャ入力、CBR、P5）。Bフレームは未対応。ffmpeg は多重化のみ |
| obs-qsv11 | 🟡 | ffmpeg の h264_qsv で代替 |
| AMF（obs-ffmpeg内） | 🟡 | ffmpeg の h264_amf で代替 |
| obs-x264 | 🟡 | ffmpeg の libx264 で代替 |
| obs-outputs: RTMP/RTMPS | 🟡 | ffmpeg の flv 出力で代替 |
| obs-outputs: SRT/RIST（obs-ffmpeg） | 🟡 | SRTは ffmpeg 経由 |
| obs-webrtc（WHIP） | ⬜ | |
| rtmp-services（サービス一覧） | ⬜ | 現在はサーバーURL直接入力 |
| obs-filters（映像）: 色補正 / クロマキー / カラーキー / ルマキー / クロップ・パッド / スケーリング / スクロール / シャープ / イメージマスク | ✅ | スケーリングはバイリニア、マスクは引き伸ばしのみ |
| obs-filters（映像）: LUT / GPU遅延 / HDRトーンマップ / 描画遅延 | ⬜ | 設定はJSONに保持される |
| obs-filters（音声）: ゲイン / ノイズゲート / ノイズ抑制（RNNoise） / コンプレッサー / アップワードコンプ / エキスパンダー / リミッター / 極性反転 / 3バンドEQ | ✅ | サイドチェーン、Speex方式は未対応 |
| obs-filters（音声）: 映像の遅延（async_delay） | ⬜ | |
| nv-filters（NVIDIA背景除去など） | ⬜ | |
| obs-transitions: fade / cut | ✅ | |
| obs-transitions: スワイプ / スライド / 色へフェード / ルマワイプ | ✅ | ルマ画像はOBSのものを同梱 |
| obs-transitions: スティンガー | ✅ | 動画（アルファ付きWebM対応）＋トランジションポイント（ミリ秒/フレーム）。トラックマットは未対応 |
| obs-browser（CEF） | ⬜ | メモリ最大の部品。軽量化方針を検討 |
| obs-websocket | ✅ | 5.x 互換（認証・RequestBatch・主要リクエスト約70種・イベント）。ツール→設定の「詳細設定」で有効化 |
| obs-vst / obs-vst3 | ⬜ | |
| frontend-tools（自動シーン切替・出力タイマー・スクリプト） | ⬜ | |
| decklink / aja | ⬜ | |
| 仮想カメラ（win-dshow内） | ⬜ | |
| linux-* / mac-* / coreaudio-encoder / oss-audio / sndio | ➖ | |

## フロントエンド（Qt → egui）

| 機能 | 状態 |
|---|---|
| メイン画面（OBS 33 と同じ配置・Yamiテーマ・OBSのアイコン/文言/フォント） | ✅ |
| プレビュー上の選択・ドラッグ移動・矢印キー移動 | ✅ |
| プレビュー上の拡大縮小・回転・切り取りハンドル | ⬜ |
| 変換メニュー（リセット/画面に合わせる/引き伸ばす/中央/回転/反転） | ✅ |
| 変換の編集ダイアログ | ✅ |
| ソースのプロパティ（対応ソースのみ） | ✅ |
| フィルター画面 | ✅ |
| 詳細オーディオプロパティ | ✅ 音量・モノラル・バランス・同期オフセット・モニタリング・トラック |
| 設定（配信/出力/映像） | 🟡 主要項目のみ |
| 設定（音声のモニタリングデバイス / ホットキー） | ✅ |
| 設定（一般/外観/アクセシビリティ/詳細） | 🟡 OBSと同じページ構成。中身は主要項目のみ |
| スタジオモード | ✅（クイックトランジションは未対応） |
| 録画の一時停止 | ✅（NVENCは再開時にキーフレーム） |
| ソース配置のスナップ（画面端・中央・他ソース、Ctrlで無効） | ✅ |
| 設定 → 一般（確認ダイアログ、配信時の自動録画/リプレイ、スクリーンキャプチャから非表示） | ✅ |
| マルチビュー / プロジェクター | ✅ マルチビュー（8シーン）・プログラムプロジェクター（ダブルクリックで全画面）。**省メモリ**: 開いている間だけ確保 |
| シーンコレクション・プロファイルの切替/複製 | ⬜（初回起動時にOBSから自動取り込み） |
| 統計ドック・ログビューア | 🟡 統計ダイアログ・ステータスバー（ログはファイル） |
| 自動構成ウィザード / アップデータ / テーマ | ⬜ |

## メモリ削減の方針

1. 使っていないバッファは確保しない（生フレームキャッシュ、ステージング面、未使用音声トラック）
2. 同じデータを複製しない（ソースごとの6ミックス分バッファを1本に）
3. Qt の代わりに egui（即時モードで部品オブジェクトを持たない）
4. フェーズ2: NVENC にGPUテクスチャを直接渡し、CPUへの読み戻しをなくす
