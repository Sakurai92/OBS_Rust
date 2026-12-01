# OBS_Rust
Rustで書き直したOBS Studio

OBS Studio（libobs とフロントエンド）のソースを参照しながら Rust で作り直したものです。目的は「OBSと同じ動きのまま、メモリ使用量を減らす」ことです。対象は Windows 10/11 です。

- 何がどこまで移植されたかは [PORTING.md](PORTING.md) を見てください。
- ライセンス: GPL-2.0-or-later（OBS Studio から派生しているため）。

## 今できること（フェーズ1）

- OBS のシーンコレクション（JSON）とプロファイル（basic.ini）の読み込み・保存。初回起動時に、今使っている OBS の設定を自動で取り込みます
- シーン / 入れ子シーン / ソースの追加・削除・並べ替え・表示切替・ロック・名前変更
- 画面キャプチャ・ウィンドウキャプチャ（Windows Graphics Capture）
- 音声入力 / 音声出力キャプチャ（WASAPI）、音声ミキサー（音量・ミュート・メーター）、同期オフセット
- 色ソース
- バウンディングボックス・切り取り・回転・反転・ブレンドモード（OBS と同じ計算式）
- フェード / カットのトランジション
- 録画（mkv / mp4 / hybrid mp4 / mov / flv / ts）と配信（RTMP / RTMPS / SRT）
  - NVENC（H.264 / HEVC / AV1）、QSV、AMF、x264 に対応
- プレビュー上でのクリック選択・ドラッグ移動・矢印キーでの移動

## 使い方

1. GitHub の Actions タブで、最新の `windows` ワークフローを開き、成果物 `obs-rust-windows` をダウンロードします
2. 展開した中にある `obs-rust.exe` を実行します（同じフォルダの `ffmpeg.exe` を録画・配信に使います）

設定ファイルの保存場所は `%APPDATA%\obs-rust\` です。OBS 本体の設定は書き換えません。

## ビルド

```
cargo build --release
```

録画・配信には `ffmpeg.exe` が必要です。`obs-rust.exe` と同じフォルダに置くか、PATH を通してください。

## 構成

| クレート | 内容 |
|---|---|
| `obsr-core` | OS に依存しない部分（シーン変換、音声ミキサー、映像出力キュー、シーンコレクション、プロファイル） |
| `obsr-win` | Windows 実装（D3D11 合成、WGC キャプチャ、WASAPI、録画/配信出力） |
| `obsr-app` | egui の画面（OBS と同じ配置） |
