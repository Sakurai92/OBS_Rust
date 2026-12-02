//! Profile / scene collection menus (OBSBasic_SceneCollections.cpp,
//! OBSBasic_Profiles.cpp): switch, new, duplicate, rename, remove.

use super::*;
use crate::locale::{tr, trf};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Prompt {
    NewCollection,
    DuplicateCollection,
    RenameCollection,
    NewProfile,
    DuplicateProfile,
    RenameProfile,
}

impl App {
    pub(super) fn collection_menu(&mut self, ui: &mut egui::Ui) {
        let cur = self.paths.collection_stem();
        for (name, stem) in self.paths.list_collections() {
            if ui.radio(stem == cur, &name).clicked() && stem != cur {
                self.switch_collection(&stem, &name);
                ui.close();
            }
        }
        ui.separator();
        for (k, p) in [
            ("New", Prompt::NewCollection),
            ("Duplicate", Prompt::DuplicateCollection),
            ("Rename", Prompt::RenameCollection),
        ] {
            if ui.button(tr(k)).clicked() {
                let name = self.engine.shared.collection.lock().name.clone();
                self.prompt = Some((
                    p,
                    if p == Prompt::RenameCollection {
                        name
                    } else {
                        String::new()
                    },
                ));
                ui.close();
            }
        }
        if ui
            .add_enabled(
                self.paths.list_collections().len() > 1,
                egui::Button::new(tr("Remove")),
            )
            .clicked()
        {
            self.remove_confirm = Some((false, self.engine.shared.collection.lock().name.clone()));
            ui.close();
        }
        ui.separator();
        if ui.button(tr("Basic.MainMenu.Import")).clicked() {
            ui.close();
            self.import_collection();
        }
        if ui.button(tr("Basic.MainMenu.Export")).clicked() {
            ui.close();
            if let Some(f) = rfd::FileDialog::new()
                .add_filter("JSON", &["json"])
                .set_file_name(format!("{cur}.json"))
                .save_file()
            {
                let c = self.engine.shared.collection.lock().clone();
                if let Err(e) = c.save(&f) {
                    self.msg(e.to_string());
                }
            }
        }
    }

    pub(super) fn profile_menu(&mut self, ui: &mut egui::Ui) {
        let cur = self.paths.profile_dir_name();
        for (name, dir) in self.paths.list_profiles() {
            if ui.radio(dir == cur, &name).clicked() && dir != cur {
                self.switch_profile(&dir);
                ui.close();
            }
        }
        ui.separator();
        for (k, p) in [
            ("New", Prompt::NewProfile),
            ("Duplicate", Prompt::DuplicateProfile),
            ("Rename", Prompt::RenameProfile),
        ] {
            if ui.button(tr(k)).clicked() {
                let name = self.profile_name.clone();
                self.prompt = Some((
                    p,
                    if p == Prompt::RenameProfile {
                        name
                    } else {
                        String::new()
                    },
                ));
                ui.close();
            }
        }
        if ui
            .add_enabled(
                self.paths.list_profiles().len() > 1,
                egui::Button::new(tr("Remove")),
            )
            .clicked()
        {
            self.remove_confirm = Some((true, self.profile_name.clone()));
            ui.close();
        }
    }

    pub(super) fn switch_collection(&mut self, stem: &str, name: &str) {
        self.save_now();
        match SceneCollection::load(&self.paths.collection_path(stem)) {
            Ok(c) => {
                self.paths.set_collection(stem, name);
                self.selected_item = None;
                *self.engine.shared.collection.lock() = c;
                self.undo.clear();
                self.engine.reset_program();
                self.dirty = false;
            }
            Err(e) => self.msg(format!("シーンコレクションを読めませんでした: {e}")),
        }
    }

    pub(super) fn switch_profile(&mut self, dir: &str) {
        let before = self.engine.shared.profile.lock().clone();
        self.paths.set_profile(dir);
        let p = self.paths.load_profile();
        let video_changed = (
            p.base_width,
            p.base_height,
            p.output_width,
            p.output_height,
            p.fps_num,
            p.fps_den,
        ) != (
            before.base_width,
            before.base_height,
            before.output_width,
            before.output_height,
            before.fps_num,
            before.fps_den,
        );
        *self.engine.shared.encoder.lock() =
            obsr_win::ffmpeg_out::VideoEncoder::from_obs_id(&p.stream_encoder);
        let mut live = p;
        if video_changed {
            // canvas size / fps changes need a restart (OBS resets video)
            live.base_width = before.base_width;
            live.base_height = before.base_height;
            live.output_width = before.output_width;
            live.output_height = before.output_height;
            live.fps_num = before.fps_num;
            live.fps_den = before.fps_den;
            self.msg(tr("Basic.Settings.ProgramRestart"));
        }
        *self.engine.shared.profile.lock() = live;
        self.profile_name = self.paths.profile_name();
    }

    pub(super) fn collection_dialogs(&mut self, ctx: &egui::Context) {
        if let Some((kind, mut name)) = self.prompt.take() {
            let (title, text) = match kind {
                Prompt::NewCollection | Prompt::DuplicateCollection => (
                    "Basic.Main.AddSceneCollection.Title",
                    "Basic.Main.AddSceneCollection.Text",
                ),
                Prompt::RenameCollection => (
                    "Basic.Main.RenameSceneCollection.Title",
                    "Basic.Main.AddSceneCollection.Text",
                ),
                Prompt::NewProfile | Prompt::DuplicateProfile => {
                    ("AddProfile.Title", "AddProfile.Text")
                }
                Prompt::RenameProfile => ("RenameProfile.Title", "AddProfile.Text"),
            };
            let mut result = None;
            egui::Modal::new(egui::Id::unique("obs-name-prompt")).show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(egui::RichText::new(tr(title)).strong());
                ui.add_space(6.0);
                ui.label(tr(text));
                let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(340.0));
                r.request_focus();
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new(tr("Cancel")).min_size(EVec2::new(80.0, 26.0)))
                        .clicked()
                    {
                        result = Some(false);
                    }
                    if ui
                        .add(egui::Button::new(tr("OK")).min_size(EVec2::new(80.0, 26.0)))
                        .clicked()
                        || ui.input(|i| i.key_pressed(egui::Key::Enter))
                    {
                        result = Some(true);
                    }
                });
            });
            match result {
                None => self.prompt = Some((kind, name)),
                Some(false) => {}
                Some(true) => {
                    let name = name.trim().to_string();
                    if name.is_empty() {
                        self.prompt = Some((kind, name));
                    } else {
                        self.apply_prompt(kind, &name);
                    }
                }
            }
        }
        if let Some((profile, name)) = self.remove_confirm.clone() {
            let mut answer = None;
            egui::Modal::new(egui::Id::unique("obs-remove-confirm")).show(ctx, |ui| {
                ui.set_width(340.0);
                ui.label(egui::RichText::new(tr("ConfirmRemove.Title")).strong());
                ui.add_space(6.0);
                ui.label(trf("ConfirmRemove.Text", &[&name]));
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new(tr("No")).min_size(EVec2::new(80.0, 26.0)))
                        .clicked()
                    {
                        answer = Some(false);
                    }
                    if ui
                        .add(egui::Button::new(tr("Yes")).min_size(EVec2::new(80.0, 26.0)))
                        .clicked()
                    {
                        answer = Some(true);
                    }
                });
            });
            if let Some(a) = answer {
                self.remove_confirm = None;
                if a {
                    if profile {
                        let cur = self.paths.profile_dir_name();
                        if let Some((_, other)) = self
                            .paths
                            .list_profiles()
                            .into_iter()
                            .find(|(_, d)| *d != cur)
                        {
                            self.switch_profile(&other);
                            self.paths.remove_profile(&cur);
                        }
                    } else {
                        let cur = self.paths.collection_stem();
                        if let Some((n, other)) = self
                            .paths
                            .list_collections()
                            .into_iter()
                            .find(|(_, s)| *s != cur)
                        {
                            self.switch_collection(&other, &n);
                            self.paths.remove_collection(&cur);
                        }
                    }
                }
            }
        }
    }

    fn apply_prompt(&mut self, kind: Prompt, name: &str) {
        match kind {
            Prompt::NewCollection | Prompt::DuplicateCollection => {
                if self.paths.list_collections().iter().any(|(n, _)| n == name) {
                    self.msg(tr("NameExists.Text"));
                    return;
                }
                self.save_now();
                let stem = self.paths.new_collection_stem(name);
                let mut c = if kind == Prompt::DuplicateCollection {
                    self.engine.shared.collection.lock().clone()
                } else {
                    let mut c = SceneCollection::new_default(name);
                    let cur = self.engine.shared.collection.lock();
                    // a new collection keeps the global audio devices, like OBS
                    c.global_audio = cur.global_audio.clone();
                    c.transitions = cur.transitions.clone();
                    c.current_transition = cur.current_transition.clone();
                    c
                };
                c.name = name.to_string();
                if let Err(e) = c.save(&self.paths.collection_path(&stem)) {
                    self.msg(e.to_string());
                    return;
                }
                self.switch_collection(&stem, name);
            }
            Prompt::RenameCollection => {
                self.with_coll(|c| c.name = name.to_string());
                self.save_now();
                let stem = self.paths.collection_stem();
                self.paths.set_collection(&stem, name);
            }
            Prompt::NewProfile | Prompt::DuplicateProfile => {
                if self.paths.list_profiles().iter().any(|(n, _)| n == name) {
                    self.msg(tr("NameExists.Text"));
                    return;
                }
                let from = (kind == Prompt::DuplicateProfile).then(|| self.paths.profile_dir());
                let dir = self.paths.create_profile(name, from.as_deref());
                self.switch_profile(&dir);
            }
            Prompt::RenameProfile => {
                let dir = self.paths.profile_dir_name();
                self.paths.rename_profile(&dir, name);
                self.paths.set_profile(&dir);
                self.profile_name = name.to_string();
            }
        }
    }
}
