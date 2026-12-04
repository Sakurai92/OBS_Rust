//! Browser source "Interact" window (window-basic-interaction.cpp): shows the
//! page and forwards mouse, wheel and keyboard input to it.

use super::App;
use eframe::egui;
use obsr_win::browser::Cmd;

#[derive(Default)]
pub struct Interact {
    pub source: Option<String>,
    tex: Option<egui::TextureHandle>,
    serial: u64,
}

/// egui key → Windows virtual key code.
fn vk(k: egui::Key) -> Option<(u32, &'static str)> {
    use egui::Key::*;
    Some(match k {
        Enter => (0x0D, "Enter"),
        Backspace => (0x08, "Backspace"),
        Tab => (0x09, "Tab"),
        Escape => (0x1B, "Escape"),
        ArrowLeft => (0x25, "ArrowLeft"),
        ArrowUp => (0x26, "ArrowUp"),
        ArrowRight => (0x27, "ArrowRight"),
        ArrowDown => (0x28, "ArrowDown"),
        Delete => (0x2E, "Delete"),
        Home => (0x24, "Home"),
        End => (0x23, "End"),
        PageUp => (0x21, "PageUp"),
        PageDown => (0x22, "PageDown"),
        _ => return None,
    })
}

impl App {
    pub(super) fn open_interact(&mut self, name: &str) {
        self.interact = Interact {
            source: Some(name.to_string()),
            ..Default::default()
        };
    }

    pub(super) fn interact_window(&mut self, ctx: &egui::Context) {
        let Some(name) = self.interact.source.clone() else {
            return;
        };
        let frame = self.engine.shared.browser_frames.lock().get(&name).cloned();
        if let Some(f) = &frame {
            let f = f.lock();
            if f.serial != self.interact.serial && f.width > 0 {
                let mut rgba = f.bgra.clone();
                for p in rgba.chunks_exact_mut(4) {
                    p.swap(0, 2);
                }
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [f.width as usize, f.height as usize],
                    &rgba,
                );
                match &mut self.interact.tex {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => {
                        self.interact.tex =
                            Some(ctx.load_texture("interact", img, egui::TextureOptions::LINEAR))
                    }
                }
                self.interact.serial = f.serial;
            }
        }
        let mut open = true;
        let mut cmds: Vec<Cmd> = Vec::new();
        egui::Window::new(format!("'{name}' との対話"))
            .open(&mut open)
            .resizable(true)
            .default_size([820.0, 640.0])
            .show(ctx, |ui| {
                let Some(tex) = &self.interact.tex else {
                    ui.label("ブラウザソースが動作していません（非表示時シャットダウン中など）");
                    return;
                };
                let size = tex.size_vec2();
                let avail = ui.available_size();
                let scale = (avail.x / size.x).min(avail.y / size.y).min(1.0).max(0.05);
                let resp = ui.add(
                    egui::Image::new((tex.id(), size * scale)).sense(egui::Sense::click_and_drag()),
                );
                if resp.clicked() || resp.drag_started() {
                    resp.request_focus();
                }
                let to_page = |p: egui::Pos2| ((p - resp.rect.min) / scale).to_pos2();
                let (hover, focused) = (resp.hovered(), resp.has_focus());
                ui.input(|i| {
                    let pos = i.pointer.hover_pos().filter(|p| resp.rect.contains(*p));
                    for e in &i.events {
                        match e {
                            egui::Event::PointerMoved(p) if resp.rect.contains(*p) => {
                                let q = to_page(*p);
                                cmds.push(Cmd::mouse("mouseMoved", q.x, q.y, "none", 0, 0.0, 0.0));
                            }
                            egui::Event::PointerButton {
                                pos: p,
                                button,
                                pressed,
                                ..
                            } if resp.rect.contains(*p) => {
                                let b = match button {
                                    egui::PointerButton::Secondary => "right",
                                    egui::PointerButton::Middle => "middle",
                                    _ => "left",
                                };
                                let q = to_page(*p);
                                let kind = if *pressed {
                                    "mousePressed"
                                } else {
                                    "mouseReleased"
                                };
                                cmds.push(Cmd::mouse(kind, q.x, q.y, b, 1, 0.0, 0.0));
                            }
                            egui::Event::MouseWheel { delta, .. } if hover => {
                                if let Some(p) = pos {
                                    let q = to_page(p);
                                    cmds.push(Cmd::mouse(
                                        "mouseWheel",
                                        q.x,
                                        q.y,
                                        "none",
                                        0,
                                        -delta.x * 40.0,
                                        -delta.y * 40.0,
                                    ));
                                }
                            }
                            egui::Event::Text(t) if focused => cmds.push(Cmd::text(t)),
                            egui::Event::Key { key, pressed, .. } if focused => {
                                if let Some((code, k)) = vk(*key) {
                                    cmds.push(Cmd::key(*pressed, code, k));
                                }
                            }
                            _ => {}
                        }
                    }
                });
            });
        if !cmds.is_empty() {
            let mut q = self.engine.shared.browser_input.lock();
            q.extend(cmds.into_iter().map(|c| (name.clone(), c)));
        }
        if !open {
            self.interact = Interact::default();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }
    }
}
