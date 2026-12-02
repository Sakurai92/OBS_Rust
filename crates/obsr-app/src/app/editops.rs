//! Edit operations from OBS' Edit menu and source context menu that are not
//! elsewhere: paste (duplicate), copy/paste transform, preview scaling,
//! hide in mixer, lock, resize output to the source size.

use super::*;
use crate::locale::{tr, trf};

impl App {
    /// Copy: the source name plus the item (for its transform), like OBS' copy.
    pub(super) fn copy_item(&mut self, id: i64) {
        let c = self.engine.shared.collection.lock();
        let it = c
            .scene(&c.current_scene)
            .and_then(|s| s.items.iter().find(|i| i.id == id))
            .cloned();
        drop(c);
        self.clipboard = it.as_ref().map(|i| i.source.clone());
        self.clip_item = it;
    }

    /// Paste (Reference) / Paste (Duplicate) into `scene`, keeping the transform.
    pub(super) fn paste_item(&mut self, scene: &str, duplicate: bool) {
        let Some(name) = self.clipboard.clone() else {
            return;
        };
        let new_name = if duplicate {
            Some(self.unique_name(&name))
        } else {
            None
        };
        let tmpl = self.clip_item.clone();
        let sel = self.with_coll(|c| {
            let src_name = match &new_name {
                Some(n) => {
                    let mut s = c.source(&name)?.clone();
                    s.name = n.clone();
                    s.uuid = obsr_core::source::new_uuid();
                    c.sources.push(s);
                    n.clone()
                }
                None => {
                    c.source(&name)?;
                    name.clone()
                }
            };
            let sc = c.scene_mut(scene)?;
            let it = sc.add(src_name);
            if let Some(t) = &tmpl {
                let id = it.id;
                *it = obsr_core::SceneItem {
                    id,
                    source: it.source.clone(),
                    ..t.clone()
                };
                it.last_width = u32::MAX;
            }
            Some(it.id)
        });
        if sel.is_some() {
            self.selected_item = sel;
        }
    }

    pub(super) fn copy_transform(&mut self, id: i64) {
        let c = self.engine.shared.collection.lock();
        self.transform_clip = c
            .scene(&c.current_scene)
            .and_then(|s| s.items.iter().find(|i| i.id == id))
            .cloned();
    }

    pub(super) fn paste_transform(&mut self, id: i64) {
        let Some(t) = self.transform_clip.clone() else {
            return;
        };
        self.edit_item(id, &move |it| {
            it.pos = t.pos;
            it.scale = t.scale;
            it.rot = t.rot;
            it.align = t.align;
            it.bounds_type = t.bounds_type;
            it.bounds_align = t.bounds_align;
            it.bounds = t.bounds;
            it.crop = t.crop;
        });
    }

    /// Edit → Transform: copy / paste transform entries.
    pub(super) fn transform_clip_menu(&mut self, ui: &mut egui::Ui, id: i64) {
        if ui
            .button(tr("Basic.MainMenu.Edit.Transform.CopyTransform"))
            .clicked()
        {
            self.copy_transform(id);
            ui.close();
        }
        if ui
            .add_enabled(
                self.transform_clip.is_some(),
                egui::Button::new(tr("Basic.MainMenu.Edit.Transform.PasteTransform")),
            )
            .clicked()
        {
            self.paste_transform(id);
            ui.close();
        }
    }

    /// Edit → Scale (preview scaling and zoom).
    pub(super) fn scaling_menu(&mut self, ui: &mut egui::Ui) {
        let (cw, ch, ow, oh) = {
            let p = self.engine.shared.profile.lock();
            (p.base_width, p.base_height, p.output_width, p.output_height)
        };
        if ui
            .radio(
                self.preview_zoom.is_none(),
                tr("Basic.MainMenu.Edit.Scale.Window"),
            )
            .clicked()
        {
            self.preview_zoom = None;
            ui.close();
        }
        let canvas = trf(
            "Basic.MainMenu.Edit.Scale.Canvas",
            &[&cw.to_string(), &ch.to_string()],
        );
        if ui.radio(self.preview_zoom == Some(1.0), canvas).clicked() {
            self.preview_zoom = Some(1.0);
            ui.close();
        }
        let out = trf(
            "Basic.MainMenu.Edit.Scale.Output",
            &[&ow.to_string(), &oh.to_string()],
        );
        let os = ow as f32 / cw.max(1) as f32;
        if ui.radio(self.preview_zoom == Some(os), out).clicked() {
            self.preview_zoom = Some(os);
            ui.close();
        }
        ui.separator();
        let cur = self.preview_zoom.unwrap_or(self.preview_scale);
        if ui.button(tr("Basic.MainMenu.Edit.Scale.ZoomIn")).clicked() {
            self.preview_zoom = Some((cur * 1.1).min(10.0));
            ui.close();
        }
        if ui.button(tr("Basic.MainMenu.Edit.Scale.ZoomOut")).clicked() {
            self.preview_zoom = Some((cur / 1.1).max(0.05));
            ui.close();
        }
        if ui
            .button(tr("Basic.MainMenu.Edit.Scale.ResetZoom"))
            .clicked()
        {
            self.preview_zoom = None;
            ui.close();
        }
    }

    /// Source menu entries OBS has besides the basics: hide in mixer, lock,
    /// resize output (source size), interact, fullscreen projector.
    pub(super) fn item_extra_menu(&mut self, ui: &mut egui::Ui, id: i64) {
        let (src, locked, audio, size) = {
            let c = self.engine.shared.collection.lock();
            let it = c
                .scene(&c.current_scene)
                .and_then(|s| s.items.iter().find(|i| i.id == id))
                .cloned();
            let s = it.as_ref().and_then(|i| c.source(&i.source)).cloned();
            (
                s.clone(),
                it.as_ref().map(|i| i.locked).unwrap_or(false),
                s.as_ref().map(|s| s.has_audio()).unwrap_or(false),
                it.as_ref().map(|i| (i.last_width, i.last_height)),
            )
        };
        let Some(src) = src else { return };
        let _ = locked;
        if audio {
            let mut hidden = mixer_hidden(&src);
            if ui.checkbox(&mut hidden, tr("HideMixer")).clicked() {
                let name = src.name.clone();
                self.with_coll(|c| {
                    if let Some(s) = c.source_mut(&name) {
                        set_mixer_hidden(s, hidden);
                    }
                });
                ui.close();
            }
        }
        if let Some((w, h)) = size.filter(|(w, h)| *w > 0 && *h > 0 && *w < 1 << 16 && *h < 1 << 16)
        {
            if ui.button(tr("ResizeOutputSizeOfSource")).clicked() {
                self.resize_output_to = Some((w, h));
                ui.close();
            }
        }
        if src.id == "browser_source" && ui.button(tr("Interact")).clicked() {
            self.interact = Some(src.name.clone());
            ui.close();
        }
        ui.menu_button(tr("Projector.Open.Source"), |ui| {
            if ui.button(tr("Projector.Window")).clicked() {
                self.open_projector(obsr_win::ViewTarget::Source(src.name.clone()));
                ui.close();
            }
            for (i, m) in obsr_win::capture::monitors().iter().enumerate() {
                if ui
                    .button(trf(
                        "Projector.Display",
                        &[&format!("{}: {}x{}", i + 1, m.width, m.height)],
                    ))
                    .clicked()
                {
                    self.open_projector_on(
                        obsr_win::ViewTarget::Source(src.name.clone()),
                        Some((m.x, m.y, m.width as u32, m.height as u32)),
                    );
                    ui.close();
                }
            }
        });
    }
}

/// OBS keeps "ミキサーから非表示" in the source's private settings ("mixer_hidden").
pub(super) fn mixer_hidden(s: &obsr_core::Source) -> bool {
    s.extra
        .get("private_settings")
        .and_then(|p| p.get("mixer_hidden"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

pub(super) fn set_mixer_hidden(s: &mut obsr_core::Source, hidden: bool) {
    let p = s
        .extra
        .entry("private_settings")
        .or_insert_with(|| serde_json::json!({}));
    if let Some(o) = p.as_object_mut() {
        o.insert("mixer_hidden".into(), hidden.into());
    }
}
