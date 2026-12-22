//! Settings → Output (outputPage of OBSBasicSettings.ui).

use super::propview::{check, combo, row};
use super::{rescale_row, tuning_rows, SettingsDraft};
use eframe::egui;
use obsr_core::locale::{tr, trf};
use obsr_core::profile::Profile;
use obsr_win::ffmpeg_out::VideoEncoder;

/// RecFormat2 value and its name, in OBS' order.
pub const FORMATS: [(&str, &str); 10] = [
    ("flv", "Basic.Settings.Output.Format.FLV"),
    ("mkv", "Basic.Settings.Output.Format.MKV"),
    ("mp4", "Basic.Settings.Output.Format.MP4"),
    ("mov", "Basic.Settings.Output.Format.MOV"),
    ("hybrid_mp4", "Basic.Settings.Output.Format.hMP4"),
    ("hybrid_mov", "Basic.Settings.Output.Format.hMOV"),
    ("fragmented_mp4", "Basic.Settings.Output.Format.fMP4"),
    ("fragmented_mov", "Basic.Settings.Output.Format.fMOV"),
    ("mpegts", "Basic.Settings.Output.Format.TS"),
    ("hls", "Basic.Settings.Output.Format.HLS"),
];

const AUDIO_RATES: [u32; 7] = [64, 96, 128, 160, 192, 256, 320];

/// ContainerSupportsCodec for the video encoders offered here (audio is AAC).
pub fn container_ok(format: &str, enc: VideoEncoder) -> bool {
    match format {
        "flv" => !matches!(enc, VideoEncoder::NvencHevc | VideoEncoder::NvencAv1),
        "mov" | "hybrid_mov" | "fragmented_mov" | "mpegts" | "ts" | "hls" => enc != VideoEncoder::NvencAv1,
        _ => true,
    }
}

/// Memory of `seconds` at `kbps`, in MiB.
fn estimate(seconds: u32, kbps: u64) -> u64 {
    (seconds as u64 * kbps * 1000 / 8 / 1024 / 1024).max(1)
}

/// SimpleRecordingEncoderChanged: what is shown below the simple output page.
fn simple_warnings(p: &Profile, stream: VideoEncoder, caps: (Option<u32>, Option<u32>)) -> Vec<String> {
    let w = |k: &'static str| tr(k).to_string();
    let mut v = Vec::new();
    if !p.ignore_recommended {
        if let Some(m) = caps.0.filter(|m| *m < p.video_bitrate_kbps) {
            v.push(trf("Basic.Settings.Output.Simple.Warn.VideoBitrate", &[&m.to_string()]));
        }
        if let Some(m) = caps.1.filter(|m| *m < p.audio_bitrate_kbps) {
            v.push(trf("Basic.Settings.Output.Simple.Warn.AudioBitrate", &[&m.to_string()]));
        }
    }
    let rec = VideoEncoder::from_obs_id(&p.rec_encoder);
    match p.rec_quality.as_str() {
        "Lossless" => {
            v.push(w("Basic.Settings.Output.Simple.Warn.Lossless"));
            v.push(w("Basic.Settings.Output.Simple.Warn.Encoder"));
        }
        "Stream" => {
            if !container_ok(&p.rec_format, stream) {
                v.push(w("Basic.Settings.Output.Simple.Warn.IncompatibleContainer"));
            }
            v.push(w("Basic.Settings.Output.Simple.Warn.CannotPause"));
        }
        _ => {
            if stream == VideoEncoder::X264 && rec == VideoEncoder::X264 {
                v.push(w("Basic.Settings.Output.Simple.Warn.Encoder"));
            }
            if !container_ok(&p.rec_format, rec) {
                v.push(w("OutputWarnings.CodecIncompatible"));
            }
        }
    }
    if p.rec_quality != "Lossless" && matches!(p.rec_format.as_str(), "mp4" | "mov") {
        v.push(w("OutputWarnings.MP4Recording"));
    }
    v
}

fn simple_encoder_name(e: VideoEncoder) -> &'static str {
    tr(match e {
        VideoEncoder::X264 => "Basic.Settings.Output.Simple.Encoder.Software",
        VideoEncoder::QsvH264 => "Basic.Settings.Output.Simple.Encoder.Hardware.QSV.H264",
        VideoEncoder::AmfH264 => "Basic.Settings.Output.Simple.Encoder.Hardware.AMD.H264",
        VideoEncoder::NvencH264 => "Basic.Settings.Output.Simple.Encoder.Hardware.NVENC.H264",
        VideoEncoder::NvencHevc => "Basic.Settings.Output.Simple.Encoder.Hardware.NVENC.HEVC",
        VideoEncoder::NvencAv1 => "Basic.Settings.Output.Simple.Encoder.Hardware.NVENC.AV1",
    })
}

fn group(ui: &mut egui::Ui, title: &str, f: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(6.0);
    ui.strong(title);
    ui.push_id(title, |ui| {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            f(ui)
        })
    });
}

fn warning(ui: &mut egui::Ui, text: impl Into<String>) {
    let c = ui.visuals().warn_fg_color;
    ui.add(egui::Label::new(egui::RichText::new(text.into()).color(c)).wrap());
}

fn pick<T: PartialEq + Copy>(ui: &mut egui::Ui, label: &str, cur: &mut T, list: &[(T, String)]) {
    let t = list.iter().find(|x| x.0 == *cur).map(|x| x.1.clone()).unwrap_or_default();
    combo(label).selected_text(t).show_ui(ui, |ui| {
        for (v, l) in list {
            ui.selectable_value(cur, *v, l);
        }
    });
}

fn audio_rate(ui: &mut egui::Ui, v: &mut u32) {
    let l = AUDIO_RATES.map(|b| (b, b.to_string()));
    pick(ui, tr("Basic.Settings.Output.AudioBitrate"), v, &l);
}

fn text(ui: &mut egui::Ui, label: &str, v: &mut String) {
    row(ui, label, |ui| ui.add(egui::TextEdit::singleline(v).desired_width(f32::INFINITY)));
}

fn folder(ui: &mut egui::Ui, label: &str, v: &mut String) {
    row(ui, label, |ui| {
        let w = (ui.available_width() - 70.0).max(80.0);
        ui.add(egui::TextEdit::singleline(v).desired_width(w));
        if ui.button(tr("Browse")).clicked() {
            let d = rfd::FileDialog::new().set_title(tr("Basic.Settings.Output.SelectDirectory")).set_directory(v.as_str());
            if let Some(f) = d.pick_folder() {
                *v = f.display().to_string();
            }
        }
    });
}

fn format(ui: &mut egui::Ui, v: &mut String) {
    let old = if v == "ts" { "mpegts" } else { v.as_str() }.to_string();
    let name = FORMATS.iter().find(|f| f.0 == old).map(|f| tr(f.1)).unwrap_or(&old).to_string();
    let r = combo(tr("Basic.Settings.Output.Format")).selected_text(name).show_ui(ui, |ui| {
        for (f, l) in FORMATS {
            if ui.selectable_label(old == f, tr(l)).clicked() {
                *v = f.into();
            }
        }
    });
    let tip = match old.as_str() {
        "fragmented_mov" => tr("Basic.Settings.Output.Format.TT.fragmented_mov"),
        "fragmented_mp4" => tr("Basic.Settings.Output.Format.TT.fragmented_mp4"),
        _ => return,
    };
    r.response.on_hover_text(super::outputs::plain(tip));
}

fn replay(ui: &mut egui::Ui, p: &mut Profile, kbps: Option<u64>, allowed: bool) {
    ui.add_enabled_ui(allowed, |ui| check(ui, &mut p.replay_enabled, tr("Basic.Settings.Output.UseReplayBuffer")));
    if !allowed {
        warning(ui, tr("Basic.Settings.Output.ReplayBuffer.UnavailableCustomFFmpeg"));
        return;
    }
    // at most 75% of the installed memory
    let max = match obsr_win::engine::total_memory_bytes() {
        0 => 8192,
        t => t * 3 / 4 / 1024 / 1024,
    };
    ui.add_enabled_ui(p.replay_enabled, |ui| {
        row(ui, tr("Basic.Settings.Output.ReplayBuffer.SecondsMax"), |ui| {
            ui.add(egui::DragValue::new(&mut p.replay_buffer_seconds).range(1..=21600).suffix(format!(" {}", tr("Seconds"))))
        });
        match kbps {
            Some(k) => {
                let mb = estimate(p.replay_buffer_seconds, k);
                if mb <= max {
                    row(ui, "", |ui| ui.label(trf("Basic.Settings.Output.ReplayBuffer.Estimate", &[&mb.to_string()])));
                } else {
                    let t = trf("Basic.Settings.Output.ReplayBuffer.EstimateTooLarge", &[&mb.to_string(), &max.to_string()]);
                    row(ui, "", |ui| warning(ui, t));
                }
            }
            None => {
                row(ui, tr("Basic.Settings.Output.ReplayBuffer.MegabytesMax"), |ui| {
                    ui.add(egui::DragValue::new(&mut p.replay_buffer_mb).range(1..=max.max(1) as u32).suffix(" MB"))
                });
                row(ui, "", |ui| ui.add(egui::Label::new(tr("Basic.Settings.Output.ReplayBuffer.EstimateUnknown")).wrap()));
            }
        }
    });
}

/// Preset, custom encoder settings (simpleOutPreset / simpleOutCustom).
fn simple_preset(ui: &mut egui::Ui, p: &mut Profile, enc: VideoEncoder) {
    check(ui, &mut p.simple_use_advanced, tr("Basic.Settings.Output.Advanced"));
    let x264 = |k: &'static str, v: &str| trf(k, &[&v]);
    let (cur, opts): (&mut String, Vec<(&str, String)>) = match enc {
        VideoEncoder::X264 => (
            &mut p.simple_preset_x264,
            vec![
                ("ultrafast", x264("Basic.Settings.Output.EncoderPreset.ultrafast", "ultrafast")),
                ("superfast", "superfast".into()),
                ("veryfast", x264("Basic.Settings.Output.EncoderPreset.veryfast", "veryfast")),
                ("faster", "faster".into()),
                ("fast", x264("Basic.Settings.Output.EncoderPreset.fast", "fast")),
            ],
        ),
        VideoEncoder::QsvH264 => {
            (&mut p.simple_preset_qsv, [("speed", "Speed"), ("balanced", "Balanced"), ("quality", "Quality")].map(|(a, b)| (a, b.into())).into())
        }
        VideoEncoder::AmfH264 => {
            (&mut p.simple_preset_amd, [("speed", "Speed"), ("balanced", "Balanced"), ("quality", "Quality")].map(|(a, b)| (a, b.into())).into())
        }
        _ => (
            &mut p.simple_preset_nvenc,
            [
                ("p1", "P1: Fastest (最低品質)"),
                ("p2", "P2: Faster (より低品質)"),
                ("p3", "P3: Fast (低品質)"),
                ("p4", "P4: Medium (中品質)"),
                ("p5", "P5: Slow (高品質)"),
                ("p6", "P6: Slower (より高品質)"),
                ("p7", "P7: Slowest (最高品質)"),
            ]
            .map(|(a, b)| (a, b.into()))
            .into(),
        ),
    };
    let t = opts.iter().find(|o| o.0 == cur.as_str()).map(|o| o.1.clone()).unwrap_or_else(|| cur.clone());
    combo(tr("Basic.Settings.Output.EncoderPreset")).selected_text(t).show_ui(ui, |ui| {
        for (v, l) in opts {
            ui.selectable_value(cur, v.to_string(), l);
        }
    });
    if p.simple_use_advanced {
        text(ui, tr("Basic.Settings.Output.CustomEncoderSettings"), &mut p.simple_x264_opts);
    }
}

fn simple(ui: &mut egui::Ui, d: &mut SettingsDraft, ask_lossless: &mut bool) {
    let caps = (!d.profile.ignore_recommended && d.profile.stream_service_type == "rtmp_common")
        .then(|| d.services.iter().find(|s| s.name == d.profile.stream_service_name))
        .flatten()
        .map(|s| (s.max_video_bitrate, s.max_audio_bitrate))
        .unwrap_or_default();
    let p = &mut d.profile;
    let encs: Vec<(VideoEncoder, String)> = VideoEncoder::ALL.iter().rev().map(|e| (*e, simple_encoder_name(*e).to_string())).collect();
    group(ui, tr("Basic.Settings.Output.Adv.Streaming"), |ui| {
        row(ui, tr("Basic.Settings.Output.VideoBitrate"), |ui| {
            ui.add(egui::DragValue::new(&mut p.video_bitrate_kbps).range(200..=1_000_000).suffix(" Kbps").speed(50))
        });
        audio_rate(ui, &mut p.audio_bitrate_kbps);
        pick(ui, tr("Basic.Settings.Output.Encoder.Video"), &mut d.encoder, &encs);
        simple_preset(ui, p, d.encoder);
    });
    group(ui, tr("Basic.Settings.Output.Adv.Recording"), |ui| {
        folder(ui, tr("Basic.Settings.Output.Simple.SavePath"), &mut p.rec_path);
        check(ui, &mut p.no_space_filename, tr("Basic.Settings.Output.NoSpaceFileName"));
        const Q: [(&str, &str); 4] = [
            ("Stream", "Basic.Settings.Output.Simple.RecordingQuality.Stream"),
            ("Small", "Basic.Settings.Output.Simple.RecordingQuality.Small"),
            ("HQ", "Basic.Settings.Output.Simple.RecordingQuality.HQ"),
            ("Lossless", "Basic.Settings.Output.Simple.RecordingQuality.Lossless"),
        ];
        let t = Q.iter().find(|q| q.0 == p.rec_quality).unwrap_or(&Q[0]).1;
        combo(tr("Basic.Settings.Output.Simple.RecordingQuality")).selected_text(tr(t)).show_ui(ui, |ui| {
            for (v, l) in Q {
                if ui.selectable_label(p.rec_quality == v, tr(l)).clicked() && p.rec_quality != v {
                    // SimpleRecordingQualityLosslessWarning
                    if v == "Lossless" {
                        *ask_lossless = true;
                    } else {
                        p.rec_quality = v.into();
                    }
                }
            }
        });
        if p.rec_quality != "Lossless" {
            format(ui, &mut p.rec_format);
        }
        if !matches!(p.rec_quality.as_str(), "Stream" | "Lossless") {
            let mut e = VideoEncoder::from_obs_id(&p.rec_encoder);
            pick(ui, tr("Basic.Settings.Output.Encoder.Video"), &mut e, &encs);
            p.rec_encoder = e.obs_id().into();
        }
        text(ui, tr("Basic.Settings.Output.CustomMuxerSettings"), &mut p.mux_custom);
    });
    group(ui, tr("ReplayBuffer"), |ui| {
        let k = (p.rec_quality == "Stream").then_some((p.video_bitrate_kbps + p.audio_bitrate_kbps) as u64);
        replay(ui, p, k, p.rec_quality != "Lossless");
    });
    ui.add_space(6.0);
    warning(ui, simple_warnings(&d.profile, d.encoder, caps).join("\n\n"));
}

fn ffmpeg_output(ui: &mut egui::Ui, p: &mut Profile) {
    let f = &mut p.ff;
    warning(ui, super::outputs::plain(tr("Basic.Settings.Output.Adv.FFmpeg.CustomModeWarning")));
    let kinds = [
        (true, tr("Basic.Settings.Output.Adv.FFmpeg.Type.RecordToFile").to_string()),
        (false, tr("Basic.Settings.Output.Adv.FFmpeg.Type.URL").to_string()),
    ];
    pick(ui, tr("Basic.Settings.Output.Adv.FFmpeg.Type"), &mut f.to_file, &kinds);
    if f.to_file {
        folder(ui, tr("Basic.Settings.Output.Adv.FFmpeg.SavePathURL"), &mut f.path);
        text(ui, "拡張子", &mut f.extension);
    } else {
        text(ui, tr("Basic.Settings.Output.Adv.FFmpeg.SavePathURL"), &mut f.url);
    }
    let hint = |ui: &mut egui::Ui, l: &'static str, v: &mut String, h: &str| {
        row(ui, tr(l), |ui| ui.add(egui::TextEdit::singleline(v).desired_width(f32::INFINITY).hint_text(h)));
    };
    let def = tr("Basic.Settings.Output.Adv.FFmpeg.AVEncoderDefault");
    hint(ui, "Basic.Settings.Output.Adv.FFmpeg.Format", &mut f.format, tr("Basic.Settings.Output.Adv.FFmpeg.FormatDefault"));
    text(ui, tr("Basic.Settings.Output.Adv.FFmpeg.MuxerSettings"), &mut f.mux_custom);
    row(ui, tr("Basic.Settings.Output.VideoBitrate"), |ui| ui.add(egui::DragValue::new(&mut f.vbitrate).range(0..=1_000_000).suffix(" Kbps").speed(50)));
    row(ui, tr("Basic.Settings.Output.Adv.FFmpeg.GOPSize"), |ui| ui.add(egui::DragValue::new(&mut f.gop).range(0..=1_000_000)));
    hint(ui, "Basic.Settings.Output.Adv.FFmpeg.VEncoder", &mut f.vencoder, def);
    text(ui, tr("Basic.Settings.Output.Adv.FFmpeg.VEncoderSettings"), &mut f.vcustom);
    row(ui, tr("Basic.Settings.Output.AudioBitrate"), |ui| ui.add(egui::DragValue::new(&mut f.abitrate).range(0..=4096).suffix(" Kbps")));
    hint(ui, "Basic.Settings.Output.Adv.FFmpeg.AEncoder", &mut f.aencoder, def);
    text(ui, tr("Basic.Settings.Output.Adv.FFmpeg.AEncoderSettings"), &mut f.acustom);
}

fn tracks(ui: &mut egui::Ui, mask: &mut u32) {
    row(ui, tr("Basic.Settings.Output.Adv.AudioTrack"), |ui| {
        for t in 0..6u32 {
            let mut on = *mask & (1 << t) != 0;
            if ui.checkbox(&mut on, (t + 1).to_string()).changed() {
                *mask ^= 1 << t;
            }
        }
    });
    if *mask == 0 {
        warning(ui, tr("OutputWarnings.NoTracksSelected"));
    }
}

/// The grid rows shared with the older pages.
fn grid(ui: &mut egui::Ui, id: &str, f: impl FnOnce(&mut egui::Ui)) {
    egui::Grid::new(id).num_columns(2).spacing([12.0, 8.0]).show(ui, f);
}

fn recording(ui: &mut egui::Ui, d: &mut SettingsDraft) {
    let stream = d.encoder;
    let p = &mut d.profile;
    let kinds = [
        (false, tr("Basic.Settings.Output.Adv.Recording.Type.Standard").to_string()),
        (true, tr("Basic.Settings.Output.Adv.Recording.Type.FFmpegOutput").to_string()),
    ];
    pick(ui, tr("Basic.Settings.Output.Adv.Recording.Type"), &mut p.ff.enabled, &kinds);
    if p.ff.enabled {
        group(ui, tr("Basic.Settings.Output.Adv.FFmpeg.Settings"), |ui| {
            ffmpeg_output(ui, p);
            tracks(ui, &mut p.rec_tracks);
        });
        return;
    }
    let same = matches!(p.rec_encoder.as_str(), "none" | "");
    let mut enc = (!same).then(|| VideoEncoder::from_obs_id(&p.rec_encoder));
    group(ui, tr("Basic.Settings.Output.Adv.Recording.Settings"), |ui| {
        folder(ui, tr("Basic.Settings.Output.Simple.SavePath"), &mut p.rec_path);
        check(ui, &mut p.no_space_filename, tr("Basic.Settings.Output.NoSpaceFileName"));
        format(ui, &mut p.rec_format);
        let mut l = vec![(None, tr("Basic.Settings.Output.Adv.Recording.UseStreamEncoder").to_string())];
        l.extend(VideoEncoder::ALL.iter().map(|e| (Some(*e), e.label().to_string())));
        pick(ui, tr("Basic.Settings.Output.Encoder.Video"), &mut enc, &l);
        p.rec_encoder = enc.map(|e| e.obs_id()).unwrap_or("none").into();
        tracks(ui, &mut p.rec_tracks);
        if enc.is_some() {
            grid(ui, "rec_rescale", |ui| rescale_row(ui, &mut p.rec_rescale, (p.output_width, p.output_height), "rt"));
        }
        text(ui, tr("Basic.Settings.Output.CustomMuxerSettings"), &mut p.mux_custom);
        check(ui, &mut p.rec_split, tr("Basic.Settings.Output.EnableSplitFile"));
        if p.rec_split {
            let ts = [
                ("Time", tr("Basic.Settings.Output.SplitFile.TypeTime")),
                ("Size", tr("Basic.Settings.Output.SplitFile.TypeSize")),
                ("Manual", tr("Basic.Settings.Output.SplitFile.TypeManual")),
            ];
            let t = ts.iter().find(|t| t.0 == p.rec_split_type).unwrap_or(&ts[0]).1;
            combo("").selected_text(t).show_ui(ui, |ui| {
                for (v, l) in ts {
                    ui.selectable_value(&mut p.rec_split_type, v.to_string(), l);
                }
            });
            match p.rec_split_type.as_str() {
                "Time" => {
                    row(ui, tr("Basic.Settings.Output.SplitFile.Time"), |ui| {
                        ui.add(egui::DragValue::new(&mut p.rec_split_time_min).range(1..=1_000_000).suffix(" 分"))
                    });
                }
                "Size" => {
                    row(ui, tr("Basic.Settings.Output.SplitFile.Size"), |ui| {
                        ui.add(egui::DragValue::new(&mut p.rec_split_size_mb).range(20..=8_388_608).suffix(" MB"))
                    });
                }
                _ => {}
            }
        }
    });
    if let Some(e) = enc {
        group(ui, tr("Basic.Settings.Output.Adv.Encoder"), |ui| grid(ui, "rec_encoder", |ui| tuning_rows(ui, &mut p.rec_tuning, e, "rt")));
    }
    // AdvOutRecCheckWarnings / AdvOutRecCheckCodecs
    ui.add_space(6.0);
    if !container_ok(&p.rec_format, enc.unwrap_or(stream)) {
        warning(ui, tr("OutputWarnings.CodecIncompatible"));
    }
    if enc.is_none() {
        warning(ui, tr("OutputWarnings.CannotPause"));
    }
    if matches!(p.rec_format.as_str(), "mp4" | "mov") {
        warning(ui, tr("OutputWarnings.MP4Recording"));
    }
}

fn advanced(ui: &mut egui::Ui, d: &mut SettingsDraft) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        for (i, k) in [
            "Basic.Settings.Output.Adv.Streaming",
            "Basic.Settings.Output.Adv.Recording",
            "Basic.Settings.Audio",
            "ReplayBuffer",
        ]
        .into_iter()
        .enumerate()
        {
            ui.selectable_value(&mut d.output_tab, i, tr(k));
        }
    });
    ui.separator();
    match d.output_tab {
        0 => {
            let encs: Vec<(VideoEncoder, String)> = VideoEncoder::ALL.iter().map(|e| (*e, e.label().to_string())).collect();
            group(ui, tr("Basic.Settings.Output.Adv.Streaming.Settings"), |ui| {
                let p = &mut d.profile;
                row(ui, tr("Basic.Settings.Output.Adv.AudioTrack"), |ui| {
                    for t in 1..=6u32 {
                        ui.radio_value(&mut p.stream_track, t, t.to_string());
                    }
                });
                pick(ui, tr("Basic.Settings.Output.Encoder.Video"), &mut d.encoder, &encs);
                grid(ui, "stream_rescale", |ui| rescale_row(ui, &mut p.stream_rescale, (p.output_width, p.output_height), "st"));
            });
            group(ui, tr("Basic.Settings.Output.Adv.Encoder"), |ui| {
                grid(ui, "stream_encoder", |ui| tuning_rows(ui, &mut d.profile.stream_tuning, d.encoder, "st"));
            });
            d.profile.video_bitrate_kbps = d.profile.stream_tuning.bitrate;
        }
        1 => recording(ui, d),
        2 => {
            const T: [&str; 6] = [
                "Basic.Settings.Output.Adv.Audio.Track1",
                "Basic.Settings.Output.Adv.Audio.Track2",
                "Basic.Settings.Output.Adv.Audio.Track3",
                "Basic.Settings.Output.Adv.Audio.Track4",
                "Basic.Settings.Output.Adv.Audio.Track5",
                "Basic.Settings.Output.Adv.Audio.Track6",
            ];
            for (i, t) in T.into_iter().enumerate() {
                group(ui, tr(t), |ui| {
                    audio_rate(ui, &mut d.profile.track_bitrates[i]);
                    text(ui, tr("Name"), &mut d.profile.track_names[i]);
                });
            }
        }
        _ => {
            let p = &mut d.profile;
            let t = if matches!(p.rec_encoder.as_str(), "none" | "") { &p.stream_tuning } else { &p.rec_tuning };
            let audio: u32 = (0..6).filter(|i| p.rec_tracks & (1 << i) != 0).map(|i| p.track_bitrates[i]).sum();
            let k = (matches!(t.rate_control.as_str(), "CBR" | "VBR" | "ABR") && t.bitrate > 0).then_some((t.bitrate + audio) as u64);
            let ok = !p.ff.enabled;
            replay(ui, p, k, ok);
        }
    }
}

pub fn show(ui: &mut egui::Ui, d: &mut SettingsDraft) {
    let adv = d.profile.output_mode == "Advanced";
    let mut m = adv;
    let l = [(false, tr("Basic.Settings.Output.Mode.Simple").to_string()), (true, tr("Basic.Settings.Output.Mode.Adv").to_string())];
    pick(ui, tr("Basic.Settings.Output.Mode"), &mut m, &l);
    if m != adv {
        d.profile.output_mode = if m { "Advanced" } else { "Simple" }.into();
    }
    if m {
        return advanced(ui, d);
    }
    let mut ask = d.ask_lossless;
    simple(ui, d, &mut ask);
    if ask {
        egui::Modal::new(egui::Id::unique("lossless")).show(ui.ctx(), |ui| {
            ui.set_width(460.0);
            ui.strong(tr("Basic.Settings.Output.Simple.Warn.Lossless.Title"));
            ui.label(super::outputs::plain(tr("Basic.Settings.Output.Simple.Warn.Lossless")));
            ui.label(tr("Basic.Settings.Output.Simple.Warn.Lossless.Msg"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                if ui.button(tr("No")).clicked() {
                    ask = false;
                }
                if ui.button(tr("Yes")).clicked() {
                    d.profile.rec_quality = "Lossless".into();
                    ask = false;
                }
            });
        });
    }
    d.ask_lossless = ask;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warnings_like_obs() {
        let mut p = Profile { rec_quality: "Stream".into(), rec_format: "flv".into(), video_bitrate_kbps: 8000, ..Default::default() };
        let w = |p: &Profile, e| simple_warnings(p, e, (Some(6000), None)).len();
        // bitrate limit, container, cannot pause
        assert_eq!(w(&p, VideoEncoder::NvencHevc), 3);
        p.ignore_recommended = true;
        assert_eq!(w(&p, VideoEncoder::X264), 1);
        p.rec_format = "mp4".into();
        p.rec_quality = "HQ".into();
        p.rec_encoder = "x264".into();
        // second software encoder, MP4
        assert_eq!(w(&p, VideoEncoder::X264), 2);
        p.rec_quality = "Lossless".into();
        assert_eq!(w(&p, VideoEncoder::X264), 2);
        assert_eq!(estimate(20, 6160), 14);
    }
}
