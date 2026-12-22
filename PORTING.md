# OBS Studio → Rust 移植表

元にしたOBS: obs-studio `6b65810`（2026-11-28時点のmaster）。対象OS: Windows 10/11。
記号: ✅ 移植済み / 🟡 一部移植・代替実装 / ⬜ 未着手 / ➖ 対象外（Windows以外専用）

## libobs（コア）

| OBS側 | Rust側 | 状態 | メモ |
|---|---|---|---|
| obs-scene.c（変換・バウンディングボックス・切り取り・ヒットテスト） | `obsr-core/scene.rs` | ✅ | `update_item_transform` / `calculate_bounds_data` を移植。グループは子アイテムに合わせて再サイズ |
| obs-scene.c（入れ子シーン） | `obsr-win/engine.rs` | ✅ | 深さ8まで |
| obs-scene.c（グループ） | — | ✅ | 読み込み・描画・グループ化/解除 |
| media-io/video-io.c | `obsr-core/video_io.rs` | ✅ | **省メモリ**: 生フレームキャッシュを使う時だけ確保 |
| media-io/audio-io.c, obs-audio.c | `obsr-core/audio.rs` | ✅ | ミックス・トラック・遅延開始・適応バッファリング（遅れたソースに合わせて最大45ティックまで増加、ログ出力も本家同様）|
| obs-audio-controls.c（フェーダー曲線・dB） | `obsr-core/audio.rs` | ✅ | 3次 / IEC / 対数 |
| obs-source.c（音量・ミュート・バランス・同期オフセット・トラック） | `obsr-core/audio.rs` | ✅ | **省メモリ**: ソースごとの出力バッファを1本化（192KB→8KB） |
| obs-source.c（モニタリング） | `audio.rs`, `wasapi.rs` | ✅ | モニタリングデバイス選択あり |
| obs-source.c（プッシュ・トゥ・トーク/ミュート） | `obsr-core/hotkey.rs` | ✅ | 遅延（ms）も移植 |
| obs-source-deinterlace.c | `compositor.rs` | ✅ | 破棄/レトロ/ブレンド/ブレンド2x/線形/線形2x/Yadif/Yadif 2x、フィールド順 |
| obs-source-transition.c | `obsr-core/transition.rs`, `engine.rs` | 🟡 | **省メモリ**: 両シーンを中間テクスチャなしで直接描画 |
| obs-video.c（描画ループ・色変換・ダウンロード・obs_reset_video） | `obsr-win/compositor.rs`, `engine.rs`, `obsr-core/color.rs` | ✅ | NV12/I420/I444/P010/I010/P216/P416/BGRA、sRGB/601/709/Rec.2100 PQ・HLG、リミテッド/フル、SDRホワイト・HDRピーク。HDR時はキャンバスを RGBA16F（線形 scRGB）。出力停止中は設定を即時反映。**省メモリ**: ステージング面は録画/配信中のみ |
| obs-video-gpu-encode.c（テクスチャエンコード） | `native_out.rs`, `mf_encode.rs` | ✅ | NV12/P010 テクスチャを D3D11 のままハードウェア MFT（NVENC/QSV/AMF）へ |
| obs-data.c / シーンコレクションJSON | `obsr-core/collection.rs` | ✅ | OBSのJSONをそのまま読み書き。未知のキーも保持 |
| util/config-file.c（basic.ini） | `obsr-core/profile.rs` | 🟡 | 出力/映像/音声の主要キー |
| obs-hotkey.c | `obsr-core/hotkey.rs`, `obsr-win/hotkeys.rs` | ✅ | 読み込み・グローバル検出・動作・設定画面での割り当て |
| obs-output.c / obs-encoder.c | `native_out.rs`, `ffmpeg_out.rs` | ✅ | ハードウェアエンコーダは自前（MFT→FLV→RTMP）。x264・固定品質・SRT/WHIP は ffmpeg |
| obs-output-delay.c（配信遅延） | `ffmpeg_out.rs` | ✅ | エンコード済みパケットをメモリで保持 |
| obs-canvas.c / obs-view.c（複数キャンバス） | — | ⬜ | OBS 31 でもプラグイン/API 専用（標準 UI からは使わない） |
| obs-properties.c（汎用プロパティUI） | `app.rs` | 🟡 | 専用画面のない種類は設定値の汎用エディタで編集 |
| obs-module.c（プラグイン読み込み） | — | ➖ | OBS の C プラグインは obs.dll の ABI（数千関数）に依存するため読み込み不可。代わりに Lua/Python スクリプト（`obs_register_source` 対応）で拡張 |
| libobs-d3d11 | `obsr-win/d3d.rs`, `compositor.rs` | 🟡 | 必要な部分のみ |
| libobs-winrt | `obsr-win/capture.rs` | ✅ | WGC |
| libobs-opengl / libobs-metal | — | ➖ | |

## プラグイン

| プラグイン | 状態 | メモ |
|---|---|---|
| win-capture: 画面キャプチャ（WGC） | ✅ | OBSの`monitor_id`（デバイスパス）照合は簡略。合わなければプライマリ |
| win-capture: 画面キャプチャ（DXGI複製） | ✅ | WGC/DXGI 切替可 |
| win-capture: ウィンドウキャプチャ（WGC） | ✅ | `title:class:exe` 形式で互換 |
| win-capture: ウィンドウキャプチャ（BitBlt） | ✅ | WGC/BitBlt 切替可（カーソル含む） |
| win-capture: ゲームキャプチャ（フック） | ✅ | D3D11（共有テクスチャ）/ D3D12 / OpenGL・D3D9（共有メモリ）/ Vulkan（暗黙レイヤー `obsr_vklayer.dll`、HKCU 登録、共有メモリ）、32bit ゲーム（inject-helper32 / hook32） |
| win-wasapi: 音声入力/出力キャプチャ | ✅ | リサンプラ付き |
| win-wasapi: アプリケーション音声キャプチャ | ✅ | プロセスループバック（`ActivateAudioInterfaceAsync`） |
| 音声モニタリング | ✅ | モニターのみ / モニターと出力 |
| win-dshow: 映像キャプチャデバイス | ✅ | 映像はプロセス内（Media Foundation）。ビデオの設定（デバイスのプロパティページ）、非表示時の非アクティブ化、解像度/FPS（出力に合わせる・最高・一覧）、映像フォーマット、色空間/範囲、上下反転、音声出力モード、カスタム音声デバイス。バッファリング・自動回転・HWデコードは設定のみ保存 |
| win-asio | ➖ | 本家 OBS にも同梱されていない（サードパーティプラグイン） |
| image-source: 画像 / スライドショー / 色ソース | ✅ | WIC。GIFアニメ・スライドショー切替効果あり |
| obs-text（GDI+テキスト） | 🟡 | GDIで描画。主要プロパティ（フォント/色/外枠/背景/ファイル読込） |
| obs-ffmpeg: メディアソース | ✅ | Media Foundation でデコード（MF が開けない形式のみ ffmpeg.exe） |
| obs-ffmpeg: 録画（ffmpeg-mux） | 🟡 | ffmpeg.exe。一時停止・分割対応 |
| obs-ffmpeg: リプレイバッファ | ✅ | エンコード済みパケットをメモリで保持（RecRBTime / RecRBSize） |
| 配信遅延（obs-output-delay） | ✅ | メモリ上で遅延 |
| obs-nvenc / qsv11 / AMF / x264 | ✅ | ハードウェアはテクスチャ直接エンコード（MFT）。x264 は ffmpeg |
| obs-outputs: RTMP/RTMPS / SRT | 🟡 | RTMP/RTMPS は自前クライアント（rtmp-stream.c 相当: 接続・publish・送信キュー・700ms/900ms のフレームドロップ・送信バイト数、RTMPS は rustls）。SRT は ffmpeg 経由 |
| obs-webrtc（WHIP） | 🟡 | ffmpeg 8+ の `whip` muxer（Opus、Bフレームなし）。Bearer トークン対応 |
| rtmp-services（サービス一覧） | ✅ | OBSの services.json を読込（サービス/サーバー選択）。カスタム/WHIP も可 |
| obs-filters（映像）: crop / color / color_key / chroma_key / luma_key / sharpness / scroll | ✅ | 本家同様フィルタ1つにつき1パス（各フィルタが自前のテクスチャへ描画） |
| obs-filters（映像）: mask（画像マスク/ブレンド） / clut（PNG・.cube） / scale（解像度） | ✅ | scaleは解像度指定のみ（サンプリング方式は共通） |
| obs-filters（映像）: gpu_delay / render_delay / hdr_tonemap | ✅ | 遅延・HDR トーンマップ（Reinhard / maxRGB） |
| obs-filters（音声）: gain / noise_gate / compressor（サイドチェーン可） / upward_compressor / expander / limiter / invert_polarity / basic_eq / async_delay | ✅ | |
| obs-filters（音声）: noise_suppress（RNNoise / Speex相当） | ✅ | nnnoiseless（RNNoiseのRust移植）。48kHzのみ。Speexは同じモデルで抑制量を制限 |
| nv-filters（NVIDIA 音声/映像エフェクト） | 🟡 | 音声（ノイズ除去 / 室内エコー除去）は NVIDIA Audio Effects SDK ランタイムを動的読み込み（無ければ RNNoise）。映像（背景除去）は未対応 |
| obs-transitions: cut / fade / swipe / slide / fade_to_color / luma wipe / stinger | ✅ | ルマ画像はOBSインストール先から、無ければ生成。スティンガーは切替点まで旧シーン |
| obs-browser | 🟡 | CEFではなく WebView2 で描画（透過対応）。window.obsstudio API（権限レベル・全関数）、フロントエンドイベント（obsSceneChanged 等）、対話ウィンドウ（マウス/ホイール/キー）、ページキャッシュ更新、OBSで音声を制御（専用ブラウザプロセス＋プロセス音声キャプチャ）。カスタムブラウザドック（user.ini ExtraBrowserDocks、操作可能）にも対応 |
| obs-websocket v5 | ✅ | 認証・公式の全リクエスト・イベント・スクリーンショット |
| obs-vst（VST 2.x） | ✅ | プラグイン選択・エディタ表示・チャンク保存 |
| スクリプト（Lua / Python） | ✅ | LuaJIT（ffi・jit 利用可）と Python 3。ソース作成/削除/フィルタ/メディア制御/音声設定、シーンアイテム（配置・バウンディング・クロップ・ブレンド・順序・info2）、トランジション、プロファイル/コレクション、スタジオモード/T バー、録画一時停止/分割/チャプター、仮想カメラ、スクリーンショット、ダイアログ/プロジェクター、`obs_hotkey_register_frontend`/save/load（設定のホットキー欄に表示）。ソース種別の登録（`obs_register_source`、video_render の gs 描画・画像読み込み）にも対応 |
| ネイティブプラグイン（.dll）読込 | ➖ | libobs の C ABI 全体の再現が必要なため対象外 |
| frontend-tools | ✅ | 出力タイマー・自動シーン切替（設定保存）・ログビューア・スクリプト |
| 仮想カメラ | ✅ | OBS互換の共有メモリ `OBSVirtualCamVideo` に出力し、同梱の DirectShow モジュール `obsr_vcam.dll`/`obsr_vcam32.dll`（OBSと同じCLSID、NV12/I420/YUY2）を初回開始時に管理者権限の regsvr32 で登録。Windows 11 の Media Foundation 仮想カメラは未対応 |
| decklink / aja | ⬜ | 専用キャプチャ機器と SDK が必要 |
| linux-* / mac-* / coreaudio-encoder / oss-audio / sndio | ➖ | |

## フロントエンド（Qt → egui）

| 機能 | 状態 |
|---|---|
| メイン画面（プレビュー＋シーン/ソース/ミキサー/トランジション/コントロール） | ✅ |
| プレビュー上の選択・移動・拡大縮小・回転ハンドル・スナップ | ✅ |
| 変換メニュー / 変換の編集ダイアログ | ✅ |
| ソースのプロパティ / フィルター画面 | ✅ 対応ソース・フィルタのみ |
| 設定（配信/出力/映像/ホットキー/WebSocket） | 🟡 主要項目 |
| 設定（一般/音声/アクセシビリティ/詳細） | 🟡 主要項目 |
| スタジオモード / プロジェクター | ✅ |
| マルチビュー | ✅ |
| シーンコレクション・プロファイルの切替/新規/複製/名前変更/削除 | ✅ |
| 録画一時停止・分割 / リプレイ保存 | ✅ |
| 自動構成ウィザード / テーマ | ✅（帯域テストあり・OBS の .obt/.ovt テーマの色を反映） |
| アップデータ | ✅ | GitHub Releases の最新版を確認（起動時/ヘルプ） |

## メモリ削減の方針

1. 使っていないバッファは確保しない（生フレームキャッシュ、ステージング面、未使用音声トラック）
2. 同じデータを複製しない（ソースごとの6ミックス分バッファを1本に）
3. Qt の代わりに egui（即時モードで部品オブジェクトを持たない）
4. フェーズ2: NVENC にGPUテクスチャを直接渡し、CPUへの読み戻しをなくす
| 統計ウィンドウ / ログファイル / クラッシュレポート / Tバー | ✅ |

## In-process encode / decode (2026-12)
- Encoders: NVENC/QSV/AMF H.264 (8-bit NV12) run as hardware Media Foundation
  MFTs inside the process (`mf_encode.rs`, `native_out.rs`); AAC via the MS AAC MFT.
  FLV mux (`obsr-core/flv.rs`, flv-mux.c) → own RTMP client for streams,
  ffmpeg `-c copy` mux process for recordings (obs-ffmpeg-mux). Others still
  encode in ffmpeg.exe. `OBSR_FFMPEG_ENCODE` forces the ffmpeg path.
- NVENC HEVC (Main / Main10 P010, BT.709/PQ/HLG tags) also runs in-process;
  FLV carries it as Enhanced RTMP 'hvc1'. AV1, x264, QSV/AMF HEVC still use ffmpeg.
- Media source: local files decode in-process via the MF source reader
  (`mf_media.rs`), real-time paced with looping. Network input, speed ≠ 100 %,
  deinterlacing and MF-unsupported files fall back to ffmpeg.exe
  (`OBSR_FFMPEG_DECODE` forces it).
- Media controls (play/pause/stop/restart/seek) for in-process media sources:
  UI bar under the preview and obs-websocket Get/SetMediaInput*/TriggerMediaInputAction.

## Low-priority items (2026-12)
- 32-bit games: hook DLL + inject helper built for i686 (obsr_hook32.dll /
  obsr_inject32.exe, = graphics-hook32 / inject-helper32); CI injects into a 32-bit GL app.
- Update check: latest GitHub release at startup ([General] EnableAutoUpdates) and Help → 更新を確認.
- Not done: Vulkan hook (needs an implicit Vulkan layer + D3D11 interop; no
  Vulkan driver in CI), DeckLink (proprietary SDK + hardware), canvases
  (libobs plugin API, no built-in UI), in-process SRT (ffmpeg.exe/libsrt still used).

## UI（本家と同じ配置・挙動）

| 項目 | 状態 | 備考 |
|---|---|---|
| メニューバー（ファイル/編集/表示/ドック/プロファイル/シーンコレクション/ツール/ヘルプ） | ✅ | 本家の順序・項目。元に戻す/やり直し、コピー/貼り付け、変換・順序・スケーリング、プレビューのロック、全画面プロジェクター、リマックス、見つからないファイル、セーフモード、OBS について |
| システムトレイ | ✅ | 表示/非表示、配信/録画/リプレイ/仮想カメラ、終了。起動時/最小化時にトレイへ |
| 字幕（実験的） | ✅ | Microsoft Speech API。選択した音声ソースを認識して CEA-608 で埋め込み |
| YouTube 連携 | ✅ | OAuth（ループバック + PKCE、クライアント ID は自分で用意）、配信の作成/既存配信の選択、作成して配信開始 |
| 言語 | ➖ | 日本語のみ（個人利用のため） |

## 本家との差（2026-12-22 時点）

UI 実行（CI の `ui` ジョブ、76 ステップ）の画面を見ながら確認したもの。

- 合成は本家と同じくリニア色空間。「SRGBオフ」と合成モード 7 種の式も本家と同じ。
- 表示/非表示トランジションはカット・フェード・スライド・スワイプ・カラーフェードが本家と同じ動き。**ルマワイプとスティンガーはフェードで代用**。
- 設定・プロパティ・フィルタなどは独立した OS ウィンドウではなく、メインウィンドウ内に表示される。
- 未対応の設定・画面: 帯域幅テスト、Twitch VOD トラック、配信サービスごとの解像度/FPS/コーデック制限、エンコーダの細かい項目（NVENC / AMF / x264 の一部）、自動構成ウィザードの一部のページ、プラグインマネージャー、ログのアップロード確認画面、YouTube の一部の項目。
- 対象外: OBS の C プラグイン、DeckLink / AJA、NVIDIA 背景除去、キャンバス、WHIP サイマルキャスト。
- 実際の GPU（NVENC など）・カメラ・配信サービスでは未確認。
