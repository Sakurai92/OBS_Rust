//! Missing Files dialog (OBSMissingFiles): lists files referenced by
//! sources / filters / transitions that do not exist, lets the user pick a
//! replacement or search a folder, then applies or ignores them. Shown when
//! a scene collection with missing files is loaded.

use super::App;
use eframe::egui;
use obsr_core::locale::{tr, trf};
use obsr_core::SceneCollection;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Where a file path lives: (source, filter or "" for the source itself, key, slideshow index).
#[derive(Clone, Debug, PartialEq)]
pub struct FileRef {
    pub source: String,
    pub filter: String,
    pub key: String,
    pub index: Option<usize>,
    pub path: String,
}

#[derive(Default)]
pub struct MissingState {
    pub open: bool,
    /// rescan at the next frame (collection loaded / menu)
    pub scan: bool,
    pub(super) rows: Vec<(FileRef, String, Status)>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Status {
    Missing,
    Found,
    Cleared,
}

fn file_keys(
    id: &str,
    s: &serde_json::Map<String, Value>,
) -> Vec<(&'static str, Option<usize>, String)> {
    let st = |k: &str| s.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let b = |k: &str, d: bool| s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
    let mut out = Vec::new();
    match id {
        "image_source" => out.push(("file", None, st("file"))),
        "ffmpeg_source" if b("is_local_file", true) => {
            out.push(("local_file", None, st("local_file")))
        }
        "browser_source" if b("is_local_file", false) => {
            out.push(("local_file", None, st("local_file")))
        }
        x if x.starts_with("text_") && b("read_from_file", false) => {
            out.push(("file", None, st("file")))
        }
        x if x.starts_with("slideshow") => {
            if let Some(a) = s.get("files").and_then(|v| v.as_array()) {
                for (i, f) in a.iter().enumerate() {
                    if let Some(p) = f.get("value").and_then(|v| v.as_str()) {
                        // folders are allowed in a slideshow
                        out.push(("files", Some(i), p.to_string()));
                    }
                }
            }
        }
        "mask_filter" | "mask_filter_v2" | "clut_filter" => {
            out.push(("image_path", None, st("image_path")))
        }
        "obs_stinger_transition" => out.push(("path", None, st("path"))),
        "wipe_transition" => {}
        _ => {}
    }
    out.retain(|(_, _, p)| !p.is_empty());
    out
}

/// All referenced files that do not exist.
pub fn missing_files(c: &SceneCollection) -> Vec<FileRef> {
    let mut out = Vec::new();
    let all = c
        .sources
        .iter()
        .chain(c.global_audio.iter().map(|(_, s)| s));
    for s in all {
        for (k, i, p) in file_keys(&s.id, &s.settings) {
            if !Path::new(&p).exists() {
                out.push(FileRef {
                    source: s.name.clone(),
                    filter: String::new(),
                    key: k.into(),
                    index: i,
                    path: p,
                });
            }
        }
        for f in &s.filters {
            for (k, i, p) in file_keys(&f.id, &f.settings) {
                if !Path::new(&p).exists() {
                    out.push(FileRef {
                        source: s.name.clone(),
                        filter: f.name.clone(),
                        key: k.into(),
                        index: i,
                        path: p,
                    });
                }
            }
        }
    }
    for t in &c.transitions {
        for (k, i, p) in file_keys(&t.id, &t.settings) {
            if !Path::new(&p).exists() {
                out.push(FileRef {
                    source: t.name.clone(),
                    filter: "\u{1}transition".into(),
                    key: k.into(),
                    index: i,
                    path: p,
                });
            }
        }
    }
    out
}

/// Write a new path for a reference.
pub fn apply(c: &mut SceneCollection, r: &FileRef, new: &str) {
    let set = |m: &mut serde_json::Map<String, Value>| match r.index {
        Some(i) => {
            if let Some(f) = m
                .get_mut(&r.key)
                .and_then(|v| v.as_array_mut())
                .and_then(|a| a.get_mut(i))
            {
                f["value"] = new.into();
            }
        }
        None => {
            m.insert(r.key.clone(), new.into());
        }
    };
    if r.filter == "\u{1}transition" {
        if let Some(t) = c.transitions.iter_mut().find(|t| t.name == r.source) {
            set(&mut t.settings);
        }
        return;
    }
    let src = if c.source(&r.source).is_some() {
        c.source_mut(&r.source)
    } else {
        c.global_audio
            .iter_mut()
            .map(|(_, s)| s)
            .find(|s| s.name == r.source)
    };
    let Some(src) = src else { return };
    if r.filter.is_empty() {
        set(&mut src.settings);
    } else if let Some(f) = src.filters.iter_mut().find(|f| f.name == r.filter) {
        set(&mut f.settings);
    }
}

/// Look for a file with the same name below `dir` (OBSMissingFiles search).
fn search(dir: &Path, name: &std::ffi::OsStr, depth: u32) -> Option<PathBuf> {
    let p = dir.join(name);
    if p.exists() {
        return Some(p);
    }
    if depth == 0 {
        return None;
    }
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        if e.path().is_dir() {
            if let Some(f) = search(&e.path(), name, depth - 1) {
                return Some(f);
            }
        }
    }
    None
}

impl App {
    pub(super) fn missing_files_window(&mut self, ctx: &egui::Context) {
        if self.missing.scan {
            self.missing.scan = false;
            let list = missing_files(&self.engine.shared.collection.lock());
            if list.is_empty() {
                if self.missing.open {
                    self.info(tr("MissingFiles.NoMissing.Title"), tr("MissingFiles.NoMissing.Text"));
                }
                self.missing.open = false;
                return;
            }
            self.missing.rows = list
                .into_iter()
                .map(|r| (r, String::new(), Status::Missing))
                .collect();
            self.missing.open = true;
        }
        if !self.missing.open {
            return;
        }
        let mut close = false;
        let mut apply_all = false;
        egui::Window::new(tr("MissingFiles"))
            .collapsible(false)
            .default_width(820.0)
            .show(ctx, |ui| {
                ui.label(tr("MissingFiles.HelpText"));
                egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                    egui::Grid::new("missing").striped(true).num_columns(4).show(ui, |ui| {
                        for h in [tr("MissingFiles.MissingFile"), tr("MissingFiles.NewFile"), "元のソース", tr("MissingFiles.State")] {
                            ui.strong(h);
                        }
                        ui.end_row();
                        for (r, new, st) in &mut self.missing.rows {
                            ui.label(&r.path);
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(new).desired_width(220.0));
                                if ui.small_button("…").clicked() {
                                    if let Some(f) = rfd::FileDialog::new().set_title(tr("MissingFiles.SelectFile")).pick_file() {
                                        *new = f.display().to_string();
                                        *st = Status::Found;
                                    }
                                }
                                if ui.small_button(tr("Clear")).clicked() {
                                    new.clear();
                                    *st = Status::Cleared;
                                }
                            });
                            ui.label(if r.filter.is_empty() || r.filter == "\u{1}transition" {
                                r.source.clone()
                            } else {
                                format!("{} ({})", r.source, r.filter)
                            });
                            ui.label(match st {
                                Status::Missing if new.is_empty() => tr("MissingFiles.Missing"),
                                Status::Missing | Status::Found => tr("MissingFiles.Found"),
                                Status::Cleared => tr("MissingFiles.Cleared"),
                            });
                            ui.end_row();
                        }
                    });
                });
                let found = self.missing.rows.iter().filter(|r| !r.1.is_empty()).count();
                ui.label(trf("MissingFiles.NumFound", &[&found, &self.missing.rows.len()]));
                ui.horizontal(|ui| {
                    if ui.button(tr("MissingFiles.Search")).clicked() {
                        if let Some(dir) = rfd::FileDialog::new().set_title(tr("MissingFiles.SelectDir")).pick_folder() {
                            for (r, new, st) in &mut self.missing.rows {
                                if new.is_empty() {
                                    if let Some(name) = Path::new(&r.path).file_name() {
                                        if let Some(f) = search(&dir, name, 4) {
                                            *new = f.display().to_string();
                                            *st = Status::Found;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(tr("Cancel")).clicked() {
                            close = true;
                        }
                        if ui.button(tr("Apply")).clicked() {
                            apply_all = true;
                            close = true;
                        }
                    });
                });
            });
        if apply_all {
            let rows: Vec<(FileRef, String, Status)> = self.missing.rows.clone();
            self.with_coll(|c| {
                for (r, new, st) in &rows {
                    if !new.is_empty() || *st == Status::Cleared {
                        apply(c, r, new);
                    }
                }
            });
        }
        if close {
            self.missing.open = false;
            self.missing.rows.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_replaces_missing() {
        let mut c = SceneCollection::new_default("t");
        let mut s = obsr_core::Source::new("image_source", "Img");
        s.settings.insert("file".into(), "Z:/nope/a.png".into());
        c.sources.push(s);
        let mut s = obsr_core::Source::new("slideshow_v2", "Show");
        s.settings.insert(
            "files".into(),
            serde_json::json!([{"value": "Z:/nope/b.png"}]),
        );
        c.sources.push(s);
        let m = missing_files(&c);
        assert_eq!(m.len(), 2);
        apply(&mut c, &m[0], "C:/a.png");
        apply(&mut c, &m[1], "C:/b.png");
        assert_eq!(
            c.source("Img").unwrap().setting_str("file"),
            Some("C:/a.png")
        );
        assert_eq!(
            c.source("Show").unwrap().settings["files"][0]["value"],
            "C:/b.png"
        );
    }
}
