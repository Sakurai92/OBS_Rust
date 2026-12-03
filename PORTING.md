# OBS Studio → Rust 移植表

元にしたOBS: obs-studio `6b65810`（2026-11-28時点のmaster）。表の更新: 2026-12-02。対象OS: Windows 10/11。
記号: ✅ 移植済み / 🟡 一部移植・代替実装 / ⬜ 未着手 / ➖ 対象外（Windows以外専用）

## libobs（コア）

| OBS側 | Rust側 | 状態 | メモ |
|---|---|---|---|
| obs-scene.c（変換・バウンディングボックス・切り取り・ヒットテスト） | `obsr-core/scene.rs` | ✅ | `update_item_transform` / `calculate_bounds_data` を移植。グループの再サイズは未対応 |
| obs-scene.c（入れ子シーン） | `obsr-win/engine.rs` | ✅ | 深さ8まで |
| obs-scene.c（グループ） | `obsr-core/collection.rs` | ✅ | OBSの`groups`配列を読み書き。Ctrl+クリックで複数選択→グループ化/解除 |
| media-io/video-io.c | `obsr-core/video_io.rs` | ✅ | **省メモリ**: 生フレームキャッシュを使う時だけ確保 |
| media-io/audio-io.c, obs-audio.c | `obsr-core/audio.rs` | 🟡 | ミックス・トラック・遅延開始は移植。適応バッファリングは簡略化 |
| obs-audio-controls.c（フェーダー曲線・dB） | `obsr-core/audio.rs` | ✅ | 3次 / IEC / 対数 |
| obs-source.c（音量・ミュート・バランス・同期オフセット・トラック） | `obsr-core/audio.rs` | ✅ | **省メモリ**: ソースごとの出力バッファを1本化（192KB→8KB） |
| obs-source.c（モニタリング） | `obsr-core/audio.rs`, `obsr-win/wasapi.rs` | ✅ | モニターのみ／モニターと出力。**省メモリ**: 監視対象が無い時はデバイスを閉じる |
| obs-source.c（プッシュ・トゥ・トーク/ミュート） | `obsr-win/hotkeys.rs` | ✅ | 押している間だけ有効（GetAsyncKeyState でポーリング） |
| obs-source-deinterlace.c | `compositor.rs` (ps_deinterlace) | 🟡 | 破棄/レトロ/ブレンド/リニア/Yadif、フィールド順。2x系とYadifは単一フレームでの近似 |
| obs-source-transition.c | `engine.rs`, `compositor.rs` | ✅ | **省メモリ**: 遷移用キャンバス2枚は遷移中だけ確保 |
| obs-video.c（描画ループ・NV12変換・ダウンロード） | `obsr-win/compositor.rs`, `engine.rs` | ✅ | **省メモリ**: ステージング面は録画/配信中のみ |
| obs-video-gpu-encode.c（テクスチャエンコード） | `obsr-win/nvenc.rs`, `compositor.rs` | ✅ | **省メモリ**: NV12テクスチャに直接描画してNVENCへ。CPUへの読み戻し無し |
| obs-data.c / シーンコレクションJSON | `obsr-core/collection.rs` | ✅ | OBSのJSONをそのまま読み書き。未知のキーも保持 |
| util/config-file.c（basic.ini） | `obsr-core/profile.rs` | 🟡 | 出力/映像/音声の主要キー |
| obs-hotkey.c | `obsr-win/hotkeys.rs` | ✅ | グローバルホットキー＋ソースごと（ミュート/解除/プッシュ・トゥ・トーク/ミュート、シーンアイテム表示/非表示）、一時停止、スタジオモード |
| obs-output.c / obs-encoder.c | `obsr-win/ffmpeg_out.rs` | 🟡 | フェーズ1はffmpeg.exe経由 |
| obs-output-delay.c（配信遅延） | `ffmpeg_out.rs` | ✅ | MPEG-TSを時刻付きで溜め、指定秒後に中継ffmpegで送出（設定→詳細→遅延配信） |
| obs-canvas.c / obs-view.c（複数キャンバス） | — | ➖ | OBS 本体の画面には無く、プラグイン（縦型配信など）向けの API。プラグインを読み込めないため対象外。コレクション内の canvases データは保持 |
| obs-properties.c（汎用プロパティUI） | `obsr-app/props.rs` | 🟡 | 汎用エディタ（数値/真偽/色/選択/ファイル）＋ソース種類ごとの専用UI |
| obs-module.c（プラグイン読み込み） | — | ➖ | OBSプラグイン（DLL）は obs.dll のC ABIに直接依存するため、libobsを持たないこの実装では読み込めない |
| libobs-d3d11 | `obsr-win/d3d.rs`, `compositor.rs` | 🟡 | 必要な部分のみ |
| libobs-winrt | `obsr-win/capture.rs` | ✅ | WGC |
| libobs-opengl / libobs-metal | — | ➖ | |

## プラグイン

| プラグイン | 状態 | メモ |
|---|---|---|
| win-capture: 画面キャプチャ（WGC） | ✅ | OBSの`monitor_id`（デバイスパス）照合は簡略。合わなければプライマリ |
| win-capture: 画面キャプチャ（DXGI複製） | ✅ | キャプチャ方式「DXGI 画面複製」。カーソル描画、アクセス喪失時に再接続 |
| win-capture: ウィンドウキャプチャ（WGC） | ✅ | `title:class:exe` 形式で互換 |
| win-capture: ウィンドウキャプチャ（BitBlt） | ✅ | PrintWindow(PW_RENDERFULLCONTENT)/BitBlt、カーソル描画 |
| win-capture: ゲームキャプチャ（フック） | 🟡 | OBSの graphics-hook と同じプロトコル（inject-helper、HookInfo共有メモリ、共有テクスチャ/共有メモリ転送）を実装。フック本体（graphics-hook64.dll 等）は**インストール済みのOBS Studioのものを使用**。無い・失敗時はWGCウィンドウキャプチャで代替 |
| win-wasapi: 音声入力/出力キャプチャ | ✅ | リサンプラ付き |
| win-wasapi: アプリケーション音声キャプチャ | ✅ | プロセスループバック（Windows 10 2004以降）。子プロセスを含む |
| win-dshow: 映像キャプチャデバイス（キャプボ/カメラ） | ✅ | Media Foundation。音声は同名の録音デバイスまたは「カスタム音声デバイス」から取り込み |
| win-asio（obs-asio） | `obsr-win/asio.rs` | 🟡 | ドライバの COM インターフェースを直接呼ぶ最小の ASIO ホスト。入力チャンネルの割り当て対応。実機未検証 |
| image-source: 画像 / 色ソース | ✅ | GIF アニメーション対応 |
| image-source: 画像スライドショー | ✅ | カット/フェード/スワイプ/スライド。**省メモリ**: 表示中と次の画像だけ読み込む（OBSは全画像を保持） |
| obs-text（GDI+テキスト） / text-freetype2 | ✅ | DirectWrite で描画（同じ設定キー）。輪郭は近似 |
| obs-ffmpeg: メディアソース | ✅ | ffmpeg.exe でデコード（映像BGRA＋音声）。再生/一時停止/停止/最初から、ループ、速度、URL入力。**省メモリ**: 最新フレーム1枚のみ保持 |
| obs-ffmpeg: 録画（ffmpeg-mux） | 🟡 | ffmpeg.exe で代替（**obs-rust.exe に内蔵**、初回に展開）。自動ファイル分割・ファイル名書式・自動再多重化に対応 |
| obs-ffmpeg: リプレイバッファ | ✅ | **省メモリ**: RAMではなく一時フォルダにセグメント保存 |
| obs-nvenc | ✅ | NVENC API 12 を直接使用（H.264/HEVC/AV1、テクスチャ入力、CBR/VBR/CQP、P1〜P7、Bフレーム）。ffmpeg は多重化のみ |
| obs-qsv11 | 🟡 | ffmpeg の h264_qsv で代替 |
| AMF（obs-ffmpeg内） | 🟡 | ffmpeg の h264_amf で代替 |
| obs-x264 | 🟡 | ffmpeg の libx264 で代替 |
| obs-outputs: RTMP/RTMPS | 🟡 | ffmpeg の flv 出力で代替 |
| obs-outputs: SRT/RIST（obs-ffmpeg） | 🟡 | SRTは ffmpeg 経由 |
| obs-webrtc（WHIP） | 🟡 | ffmpeg 8 の whip マルチプレクサ（Opus音声、Bearerトークン）。サーバーURLが http(s) ならWHIP |
| rtmp-services（サービス一覧） | ✅ | OBSの services.json を同梱（サービス/サーバー/ストリームキー取得リンク/推奨ビットレート） |
| obs-filters（映像）: 色補正 / クロマキー / カラーキー / ルマキー / クロップ・パッド / スケーリング / スクロール / シャープ / イメージマスク | ✅ | スケーリングはバイリニア、マスクは引き伸ばしのみ |
| obs-filters（映像）: LUT / 描画遅延 | ✅ | LUTはPNG(512x512)と.cube、量。描画遅延はテクスチャのコピーを再利用プールで保持 |
| obs-filters（映像）: HDRトーンマップ | 🟡 | 設定は OBS と同じ。OBS と同じく SDR ソースでは素通し（このパイプラインは SDR のみ） |
| obs-filters（音声）: ゲイン / ノイズゲート / ノイズ抑制（RNNoise / Speex 方式） / コンプレッサー（サイドチェーン） / アップワードコンプ / エキスパンダー / リミッター / 極性反転 / 3バンドEQ | ✅ | Speex 方式は同じ設定値で動く独自のスペクトル抑制 |
| obs-filters（映像）: 映像の遅延（async_delay） | ✅ | |
| nv-filters: NVIDIA 背景除去 | 🟡 | Maxine Video Effects ランタイムを実行時に読み込み（D3D11 連携、マスクシェーダーは OBS と同じ）。背景ぼかし・音声エフェクトは未対応。RTX 実機未検証 |
| obs-transitions: fade / cut | ✅ | |
| obs-transitions: スワイプ / スライド / 色へフェード / ルマワイプ | ✅ | ルマ画像はOBSのものを同梱 |
| obs-transitions: スティンガー | ✅ | 動画（アルファ付きWebM対応）＋トランジションポイント（ミリ秒/フレーム）＋トラックマット |
| obs-browser（CEF） | 🟡 | **CEFの代わりに Edge WebView2**（Windows標準ランタイム）。コンポジションコントローラ→WGC（CreateFromVisual）で透過を保持。URL/ローカルファイル/サイズ/カスタムCSS。**省メモリ**: CEF本体（約100MB超）を同梱しない。音声の再ルーティング・ページ操作権限は未対応 |
| obs-websocket | ✅ | 5.x 互換（認証・RequestBatch・主要リクエスト約70種・イベント）。ツール→設定の「詳細設定」で有効化 |
| obs-vst | ✅ | VST 2.x ホスト（プラグイン検索フォルダはOBSと同じ、512フレーム単位処理、エディタウィンドウ、chunk_data互換） |
| obs-vst3 | ⬜ | OBS本体にも無し |
| frontend-tools: 自動シーンスイッチャー / 出力タイマー | ✅ | 設定はOBSと同じくシーンコレクションの modules に保存 |
| frontend-tools / obs-scripting: スクリプト | 🟡 | **Lua**（obslua 互換のサブセット）と **Python**（ユーザーの Python で obspython 互換モジュールを動かす橋渡し方式）。対応 API は同じ範囲 |
| decklink | 🟡 | DeckLink SDK 12 の COM API。信号の自動検出、UYVY→BGRA、カード音声。実機未検証 |
| aja | ⬜ | AJA NTV2 SDK（C++ ライブラリ）のリンクが必要なため未実装 |
| マルチトラック映像配信（Twitch Enhanced Broadcasting） | ⬜ | Twitch 専用の設定配信サービスと複数エンコード同時送出が必要なため未実装 |
| 仮想カメラ（win-dshow内） | ✅ | OBSと同じ共有メモリキュー（OBSVirtualCamVideo）に NV12 を書き込み。ドライバは**インストール済みのOBS Studioのものを使用** |
| linux-* / mac-* / coreaudio-encoder / oss-audio / sndio | ➖ | |

## フロントエンド（Qt → egui）

| 機能 | 状態 |
|---|---|
| メイン画面（OBS 33 と同じ配置・Yamiテーマ・OBSのアイコン/文言/フォント） | ✅ |
| プレビュー上の選択・ドラッグ移動・矢印キー移動 | ✅ |
| プレビュー上の拡大縮小・回転・切り取りハンドル | ✅ 8ハンドル＋回転ハンドル、Shiftで縦横比解除/15°刻み、Altで切り取り |
| 変換メニュー（リセット/画面に合わせる/引き伸ばす/中央/回転/反転） | ✅ |
| 変換の編集ダイアログ | ✅ |
| ソースのプロパティ（対応ソースのみ） | ✅ |
| フィルター画面 | ✅ |
| 詳細オーディオプロパティ | ✅ 音量・モノラル・バランス・同期オフセット・モニタリング・トラック |
| 設定（配信/出力/映像） | 🟡 サービス一覧・遅延配信・WHIPを含む主要項目 |
| 設定（音声のモニタリングデバイス / ホットキー） | ✅ |
| 設定（一般/外観/アクセシビリティ/詳細） | 🟡 OBSと同じページ構成。中身は主要項目のみ |
| スタジオモード | ✅ クイックトランジション・Tバー・シーン入れ替え |
| 録画の一時停止 | ✅（NVENCは再開時にキーフレーム） |
| ソース配置のスナップ（画面端・中央・他ソース、Ctrlで無効） | ✅ |
| 設定 → 一般（確認ダイアログ、配信時の自動録画/リプレイ、スクリーンキャプチャから非表示） | ✅ |
| マルチビュー / プロジェクター | ✅ マルチビュー（8シーン）・プログラム/プレビュー/シーン/ソースのプロジェクター（ダブルクリックで全画面）。**省メモリ**: 開いている間だけ確保 |
| シーンコレクション・プロファイルの切替/複製 | ✅ 新規/複製/名前変更/削除/インポート/エクスポート |
| 統計ドック・ログビューア | ✅ 統計ダイアログ・ステータスバー・ログビューア |
| 自動構成ウィザード | 🟡 使用目的/映像/配信情報→推定結果→適用。帯域幅テストは無し（サービスの推奨ビットレートから推定） |
| アップデータ | 🟡 GitHub Releases の最新版を確認して通知（自動インストールはしない） |
| テーマ | ✅ Yami のスタイル（Default/Classic/Grey/Light/Acri/Rachni）を実行中に切替 |

## メモリ削減の方針

1. 使っていないバッファは確保しない（生フレームキャッシュ、ステージング面、未使用音声トラック）
2. 同じデータを複製しない（ソースごとの6ミックス分バッファを1本に）
3. Qt の代わりに egui（即時モードで部品オブジェクトを持たない）
4. フェーズ2: NVENC にGPUテクスチャを直接渡し、CPUへの読み戻しをなくす

## 追加分（2026-12-02）

元に戻す/やり直し、録画の再多重化、スクリーンショット（出力/プレビュー/シーン/ソース）、ソースの表示/非表示トランジション、字幕（Windows 音声認識→CEA-608、NVENC H.264 配信のみ）、カスタムブラウザドック、色空間/色範囲、縮小フィルタ（バイキュービック/ランチョス/エリア）、エンコーダ詳細（レート制御・キーフレーム間隔・プリセット・プロファイル・Bフレーム）、自動再接続、プロセス優先度、ブラウザソースの「OBS経由で音声を制御」。

## 追加分（2026-12-02 第2弾：OBS 仕様への突き合わせ）

- 設定画面を OBSBasicSettings.ui と項目単位で揃えた（出力の基本/詳細モード、録画品質、別エンコーダ、再スケール、カスタム FFmpeg 出力、音声トラック1〜6、グローバル音声デバイス、メーター、FPS 種別、ホットキー入力欄、アクセシビリティ色、外観のフォント倍率/密度、ネットワーク、アダプタ選択など）
- システムトレイ、終了確認、プレビュー無効化、セーフエリア、間隔ヘルパー、マルチビュー全10レイアウト、プロジェクター設定、メーターの減衰/ピークホールド/トゥルーピーク
- NVIDIA ぼかし/背景ぼかし、NVIDIA オーディオエフェクト、インターレース解除（libobs のシェーダー移植）
- 自動構成の帯域幅テスト、自動アップデート（リリース配布）、ブラウザの window.obsstudio API・ページ権限・対話ウィンドウ
- 編集メニュー/ソースメニューの不足分（複製貼り付け、変換コピー、ブレンド方法、ミキサーから非表示など）

未対応・近似: 動的ビットレート/バインドIP/新ネットワークコード（ffmpeg では不可、設定値の保存のみ）、ブレンド方法の sRGB 差異（保存のみ）、2x インターレース解除はソースが2フレームごとに更新される前提、プロファイルのインポート/エクスポート・不足ファイル・クラッシュレポート・セーフモード・シーンのグリッド表示・フルハイトドックは実装済み（第3弾）

## Round 4 (2026-12-03)
- HEVC HDR: mastering display (SEI 137) + content light level (SEI 144) on keyframes
- Linear (sRGB-aware) blending per item, `blend_method` = default / srgb_off
- Still open: DXGI duplication HDR, adaptive audio buffering, script API breadth, HDR preview spacing labels
- DXGI duplication: DuplicateOutput1 with FP16 first (HDR monitors give scRGB frames; cursor overlay only on SDR frames)
- Adaptive audio buffering like libobs (late data adds buffering in ticks, max 45 ticks; fixed in low latency mode)
- HDR preview: spacing/size labels drawn with a pixel font
- Script API: ~90 more obspython/obslua functions (scene item transform/order/lock/blend, source create/remove/rename/size/active/sync/mixers/monitoring/balance/media, transitions, profiles, scene collections, screenshots, projectors, split file, frame stats, vec2)
- Script hotkeys: obs_hotkey_register_frontend (bindings in Settings → Hotkeys, callbacks get pressed/released), obs_hotkey_save/load accepted
- Script filter handles: obs_source_get_filter_by_name → settings/update/enabled work on filters
- obs_frontend_recording_add_chapter: chapter markers remuxed into MP4/MOV/MKV after the file finishes
- obs_frontend_reset_video
