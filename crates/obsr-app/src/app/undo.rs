//! 編集 → 元に戻す / やり直し (OBS' undo_stack): every UI edit of the scene
//! collection goes through `with_coll`, which snapshots the collection before
//! the first change of a gesture; the snapshot is committed when the mouse is
//! released, so a whole drag is one undo step like in OBS.

use obsr_core::SceneCollection;
use serde_json::Value;

const MAX: usize = 30;

#[derive(Default)]
pub(super) struct Undo {
    undo: Vec<Value>,
    redo: Vec<Value>,
    pending: Option<Value>,
    /// set while undo/redo replaces the collection (not recorded)
    restoring: bool,
}

/// Selection / program state is not an edit.
fn strip(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        for k in ["current_scene", "current_program_scene", "modules"] {
            o.remove(k);
        }
    }
    v
}

impl Undo {
    pub fn before_change(&mut self, c: &SceneCollection) {
        if !self.restoring && self.pending.is_none() {
            self.pending = Some(c.to_json());
        }
    }

    /// Called once per frame when no mouse button is held.
    pub fn commit(&mut self, c: &SceneCollection) {
        let Some(before) = self.pending.take() else {
            return;
        };
        let now = c.to_json();
        if strip(before.clone()) == strip(now) {
            return;
        }
        self.undo.push(before);
        if self.undo.len() > MAX {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn swap(from: &mut Vec<Value>, to: &mut Vec<Value>, c: &mut SceneCollection) -> bool {
        let Some(v) = from.pop() else { return false };
        let Ok(mut restored) = SceneCollection::from_json(&v.to_string()) else {
            return false;
        };
        // keep what's on air and the plugin/module data as they are now
        restored.current_scene = c.current_scene.clone();
        restored.current_program_scene = c.current_program_scene.clone();
        if let Some(m) = c.extra.get("modules") {
            restored.extra.insert("modules".into(), m.clone());
        }
        if restored.scene(&restored.current_scene).is_none() {
            restored.current_scene = restored.scene_order.first().cloned().unwrap_or_default();
        }
        if restored.scene(&restored.current_program_scene).is_none() {
            restored.current_program_scene = restored.current_scene.clone();
        }
        to.push(c.to_json());
        *c = restored;
        true
    }

    pub fn undo(&mut self, c: &mut SceneCollection) -> bool {
        self.pending = None;
        Self::swap(&mut self.undo, &mut self.redo, c)
    }

    pub fn redo(&mut self, c: &mut SceneCollection) -> bool {
        self.pending = None;
        Self::swap(&mut self.redo, &mut self.undo, c)
    }

    /// A new collection was loaded: history doesn't carry over.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_roundtrip() {
        let mut c = SceneCollection::new_default("t");
        let first = c.scene_order[0].clone();
        c.current_scene = first;
        let mut u = Undo::default();
        u.before_change(&c);
        c.add_scene("B");
        u.commit(&c);
        assert!(u.can_undo());
        assert!(u.undo(&mut c));
        assert!(c.scene("B").is_none());
        assert!(u.redo(&mut c));
        assert!(c.scene("B").is_some());
        // selection change alone is not recorded
        u.before_change(&c);
        c.current_scene = "B".into();
        u.commit(&c);
        assert_eq!(u.undo.len(), 1);
    }
}
