//! Scene collection load/save, compatible with OBS'
//! `%APPDATA%\obs-studio\basic\scenes\<name>.json` (port of obs_load_sources /
//! obs_save_source / scene_load_item / scene_save_item).

use crate::math::Vec2;
use crate::scene::{Align, BlendType, BoundsType, Crop, ScaleFilter, Scene, SceneItem};
use crate::source::{source_caps, Filter, Source, SourceKind};
use serde_json::{json, Map, Value};
use std::path::Path;

#[derive(thiserror::Error, Debug)]
pub enum CollectionError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid collection: {0}")]
    Invalid(String),
}

#[derive(Clone, Debug, Default)]
pub struct Transition {
    pub id: String,
    pub name: String,
    pub settings: Map<String, Value>,
}

#[derive(Clone, Debug, Default)]
pub struct SceneCollection {
    pub name: String,
    pub sources: Vec<Source>,
    pub scenes: Vec<Scene>,
    pub scene_order: Vec<String>,
    pub current_scene: String,
    pub current_program_scene: String,
    pub current_transition: String,
    pub transition_duration_ms: u32,
    pub transitions: Vec<Transition>,
    /// Global audio devices (Settings > Audio): `DesktopAudioDevice1`, `AuxAudioDevice1`, ...
    pub global_audio: Vec<(String, Source)>,
    /// Top-level keys not interpreted (modules, quick_transitions, ...).
    pub extra: Map<String, Value>,
}

fn vec2(v: Option<&Value>) -> Option<Vec2> {
    let v = v?;
    Some(Vec2::new(
        v.get("x")?.as_f64()? as f32,
        v.get("y")?.as_f64()? as f32,
    ))
}
fn f(v: &Value, k: &str, d: f64) -> f64 {
    v.get(k).and_then(|x| x.as_f64()).unwrap_or(d)
}
fn i(v: &Value, k: &str, d: i64) -> i64 {
    v.get(k).and_then(|x| x.as_i64()).unwrap_or(d)
}
fn b(v: &Value, k: &str, d: bool) -> bool {
    v.get(k).and_then(|x| x.as_bool()).unwrap_or(d)
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

fn scale_filter_from(s: &str) -> ScaleFilter {
    match s {
        "point" => ScaleFilter::Point,
        "bilinear" => ScaleFilter::Bilinear,
        "bicubic" => ScaleFilter::Bicubic,
        "lanczos" => ScaleFilter::Lanczos,
        "area" => ScaleFilter::Area,
        _ => ScaleFilter::Disable,
    }
}
fn scale_filter_str(f: ScaleFilter) -> &'static str {
    match f {
        ScaleFilter::Disable => "disable",
        ScaleFilter::Point => "point",
        ScaleFilter::Bilinear => "bilinear",
        ScaleFilter::Bicubic => "bicubic",
        ScaleFilter::Lanczos => "lanczos",
        ScaleFilter::Area => "area",
    }
}
pub fn blend_from(s: &str) -> BlendType {
    match s {
        "additive" => BlendType::Additive,
        "subtract" => BlendType::Subtract,
        "screen" => BlendType::Screen,
        "multiply" => BlendType::Multiply,
        "lighten" => BlendType::Lighten,
        "darken" => BlendType::Darken,
        _ => BlendType::Normal,
    }
}
pub fn blend_str(bt: BlendType) -> &'static str {
    match bt {
        BlendType::Normal => "normal",
        BlendType::Additive => "additive",
        BlendType::Subtract => "subtract",
        BlendType::Screen => "screen",
        BlendType::Multiply => "multiply",
        BlendType::Lighten => "lighten",
        BlendType::Darken => "darken",
    }
}

pub const GLOBAL_AUDIO_KEYS: &[&str] = &[
    "DesktopAudioDevice1",
    "DesktopAudioDevice2",
    "AuxAudioDevice1",
    "AuxAudioDevice2",
    "AuxAudioDevice3",
    "AuxAudioDevice4",
];

const SOURCE_KEYS: &[&str] = &[
    "id",
    "versioned_id",
    "name",
    "uuid",
    "settings",
    "volume",
    "muted",
    "mixers",
    "balance",
    "sync",
    "monitoring_type",
    "monitoring_enabled",
    "enabled",
    "filters",
];

fn load_source(v: &Value) -> Source {
    let id = s(v, "id");
    let mut src = Source::new(id, s(v, "name"));
    src.versioned_id = v
        .get("versioned_id")
        .and_then(|x| x.as_str())
        .unwrap_or(id)
        .to_string();
    if let Some(u) = v.get("uuid").and_then(|x| x.as_str()) {
        src.uuid = u.to_string();
    }
    let (kind, caps) = source_caps(id);
    src.kind = kind;
    src.caps = caps;
    src.settings = v
        .get("settings")
        .and_then(|x| x.as_object())
        .cloned()
        .unwrap_or_default();
    src.volume = f(v, "volume", 1.0) as f32;
    src.muted = b(v, "muted", false);
    src.mixers = i(v, "mixers", 0x3F) as u32;
    src.balance = f(v, "balance", 0.5) as f32;
    src.sync = i(v, "sync", 0);
    // OBS 33: monitoring is on or off ("monitor only" became on)
    let on = match v.get("monitoring_enabled").and_then(|x| x.as_bool()) {
        Some(b) => b,
        None => i(v, "monitoring_type", 0) != 0,
    };
    src.monitoring_type = if on { 2 } else { 0 };
    src.enabled = b(v, "enabled", true);
    if let Some(fs) = v.get("filters").and_then(|x| x.as_array()) {
        src.filters = fs
            .iter()
            .map(|fv| Filter {
                id: s(fv, "id").to_string(),
                name: s(fv, "name").to_string(),
                enabled: b(fv, "enabled", true),
                settings: fv
                    .get("settings")
                    .and_then(|x| x.as_object())
                    .cloned()
                    .unwrap_or_default(),
            })
            .collect();
    }
    if let Some(o) = v.as_object() {
        for (k, val) in o {
            if !SOURCE_KEYS.contains(&k.as_str()) {
                src.extra.insert(k.clone(), val.clone());
            }
        }
    }
    src
}

fn load_item(v: &Value) -> SceneItem {
    let mut it = SceneItem::new(i(v, "id", 0), s(v, "name"));
    it.visible = b(v, "visible", true);
    it.locked = b(v, "locked", false);
    it.rot = f(v, "rot", 0.0) as f32;
    it.align = Align(i(v, "align", 5) as u32);
    it.pos = vec2(v.get("pos")).unwrap_or(Vec2::ZERO);
    it.scale = vec2(v.get("scale")).unwrap_or(Vec2::ONE);
    it.bounds_type = BoundsType::from_i64(i(v, "bounds_type", 0));
    it.bounds_align = Align(i(v, "bounds_align", 0) as u32);
    it.bounds = vec2(v.get("bounds")).unwrap_or(Vec2::ZERO);
    it.crop_to_bounds = b(v, "bounds_crop", false);
    it.crop = Crop {
        left: i(v, "crop_left", 0).max(0) as u32,
        top: i(v, "crop_top", 0).max(0) as u32,
        right: i(v, "crop_right", 0).max(0) as u32,
        bottom: i(v, "crop_bottom", 0).max(0) as u32,
    };
    it.scale_filter = scale_filter_from(s(v, "scale_filter"));
    it.blend = blend_from(s(v, "blend_type"));
    if let Some(o) = v.as_object() {
        for (k, val) in o {
            if !ITEM_KEYS.contains(&k.as_str()) {
                it.extra.insert(k.clone(), val.clone());
            }
        }
    }
    it
}

const ITEM_KEYS: &[&str] = &[
    "name",
    "source_uuid",
    "id",
    "visible",
    "locked",
    "rot",
    "align",
    "pos",
    "scale",
    "bounds_type",
    "bounds_align",
    "bounds",
    "bounds_crop",
    "crop_left",
    "crop_top",
    "crop_right",
    "crop_bottom",
    "scale_filter",
    "blend_type",
];

fn save_item(it: &SceneItem, uuid: &str) -> Value {
    let mut v = json!({
        "name": it.source, "source_uuid": uuid, "id": it.id,
        "visible": it.visible, "locked": it.locked, "rot": it.rot, "align": it.align.0,
        "pos": {"x": it.pos.x, "y": it.pos.y}, "scale": {"x": it.scale.x, "y": it.scale.y},
        "bounds_type": it.bounds_type as i64, "bounds_align": it.bounds_align.0,
        "bounds": {"x": it.bounds.x, "y": it.bounds.y}, "bounds_crop": it.crop_to_bounds,
        "crop_left": it.crop.left, "crop_top": it.crop.top, "crop_right": it.crop.right, "crop_bottom": it.crop.bottom,
        "scale_filter": scale_filter_str(it.scale_filter), "blend_type": blend_str(it.blend),
        "blend_method": if it.srgb_off() { "srgb_off" } else { "default" },
    });
    if let Some(o) = v.as_object_mut() {
        for (k, val) in &it.extra {
            o.entry(k.clone()).or_insert_with(|| val.clone());
        }
    }
    v
}

/// libobs apply_group_transform: an item's transform outside its group.
fn leave_group(it: &mut SceneItem, g: &SceneItem) {
    it.pos = g.draw_transform.apply(it.pos);
    it.scale = Vec2::new(it.scale.x * g.output_scale.x, it.scale.y * g.output_scale.y);
    it.bounds = Vec2::new(it.bounds.x * g.output_scale.x.abs(), it.bounds.y * g.output_scale.y.abs());
    it.rot += g.rot;
}

/// libobs remove_group_transform: the reverse of `leave_group`.
fn enter_group(it: &mut SceneItem, g: &SceneItem) {
    let Some(inv) = g.draw_transform.inverse() else { return };
    let (x, y) = (g.output_scale.x, g.output_scale.y);
    it.pos = inv.apply(it.pos);
    it.scale = Vec2::new(it.scale.x / x, it.scale.y / y);
    it.bounds = Vec2::new(it.bounds.x / x.abs(), it.bounds.y / y.abs());
    it.rot -= g.rot;
}

impl SceneCollection {
    pub fn load(path: &Path) -> Result<Self, CollectionError> {
        let text = std::fs::read_to_string(path)?;
        Self::from_json(&text)
    }

    pub fn from_json(text: &str) -> Result<Self, CollectionError> {
        let root: Value = serde_json::from_str(text)?;
        let obj = root
            .as_object()
            .ok_or_else(|| CollectionError::Invalid("root is not an object".into()))?;
        let mut c = SceneCollection {
            name: s(&root, "name").to_string(),
            current_scene: s(&root, "current_scene").to_string(),
            current_program_scene: s(&root, "current_program_scene").to_string(),
            current_transition: s(&root, "current_transition").to_string(),
            transition_duration_ms: i(&root, "transition_duration", 300) as u32,
            ..Default::default()
        };
        for sv in root
            .get("sources")
            .and_then(|x| x.as_array())
            .into_iter()
            .flatten()
        {
            let src = load_source(sv);
            if matches!(src.kind, SourceKind::Scene | SourceKind::Group) {
                let mut scene = Scene::new(src.name.clone());
                for iv in sv
                    .pointer("/settings/items")
                    .and_then(|x| x.as_array())
                    .into_iter()
                    .flatten()
                {
                    scene.items.push(load_item(iv));
                }
                scene.next_id = sv
                    .pointer("/settings/id_counter")
                    .and_then(|x| x.as_i64())
                    .unwrap_or_else(|| scene.items.iter().map(|i| i.id).max().unwrap_or(0) + 1);
                c.scenes.push(scene);
            }
            c.sources.push(src);
        }
        c.scene_order = root
            .get("scene_order")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().map(|v| s(v, "name").to_string()).collect())
            .unwrap_or_else(|| c.scenes.iter().map(|s| s.name.clone()).collect());
        for tv in root
            .get("transitions")
            .and_then(|x| x.as_array())
            .into_iter()
            .flatten()
        {
            c.transitions.push(Transition {
                id: s(tv, "id").to_string(),
                name: s(tv, "name").to_string(),
                settings: tv
                    .get("settings")
                    .and_then(|x| x.as_object())
                    .cloned()
                    .unwrap_or_default(),
            });
        }
        for key in GLOBAL_AUDIO_KEYS {
            if let Some(v) = root.get(*key) {
                c.global_audio.push((key.to_string(), load_source(v)));
            }
        }
        for (k, v) in obj {
            if GLOBAL_AUDIO_KEYS.contains(&k.as_str()) {
                continue;
            }
            if !matches!(
                k.as_str(),
                "name"
                    | "sources"
                    | "scene_order"
                    | "current_scene"
                    | "current_program_scene"
                    | "current_transition"
                    | "transition_duration"
                    | "transitions"
            ) {
                c.extra.insert(k.clone(), v.clone());
            }
        }
        Ok(c)
    }

    fn source_json(&self, src: &Source) -> Value {
        let mut o = src.extra.clone();
        let mut settings = src.settings.clone();
        if let Some(scene) = self.scene(&src.name) {
            if matches!(src.kind, SourceKind::Scene | SourceKind::Group) {
                let items: Vec<Value> = scene
                    .items
                    .iter()
                    .map(|it| {
                        save_item(
                            it,
                            self.source(&it.source)
                                .map(|s| s.uuid.as_str())
                                .unwrap_or(""),
                        )
                    })
                    .collect();
                settings.insert("items".into(), Value::Array(items));
                settings.insert("id_counter".into(), json!(scene.next_id));
            }
        }
        o.insert("id".into(), json!(src.id));
        o.insert("versioned_id".into(), json!(src.versioned_id));
        o.insert("name".into(), json!(src.name));
        o.insert("uuid".into(), json!(src.uuid));
        o.insert("settings".into(), Value::Object(settings));
        o.insert("volume".into(), json!(src.volume));
        o.insert("muted".into(), json!(src.muted));
        o.insert("mixers".into(), json!(src.mixers));
        o.insert("balance".into(), json!(src.balance));
        o.insert("sync".into(), json!(src.sync));
        o.insert("monitoring_type".into(), json!(src.monitoring_type));
        o.insert("monitoring_enabled".into(), json!(src.monitoring_type != 0));
        o.insert("enabled".into(), json!(src.enabled));
        o.insert(
            "filters".into(),
            Value::Array(
                src.filters
                    .iter()
                    .map(|f| json!({"id": f.id, "versioned_id": f.id, "name": f.name, "enabled": f.enabled, "settings": f.settings}))
                    .collect(),
            ),
        );
        Value::Object(o)
    }

    pub fn to_json(&self) -> Value {
        let mut sources = Vec::new();
        for src in &self.sources {
            sources.push(self.source_json(src));
        }
        let mut root = self.extra.clone();
        for (k, src) in &self.global_audio {
            root.insert(k.clone(), self.source_json(src));
        }
        root.insert("name".into(), json!(self.name));

        root.insert("sources".into(), Value::Array(sources));
        root.insert(
            "scene_order".into(),
            Value::Array(
                self.scene_order
                    .iter()
                    .map(|n| json!({"name": n}))
                    .collect(),
            ),
        );
        root.insert("current_scene".into(), json!(self.current_scene));
        root.insert(
            "current_program_scene".into(),
            json!(self.current_program_scene),
        );
        root.insert("current_transition".into(), json!(self.current_transition));
        root.insert(
            "transition_duration".into(),
            json!(self.transition_duration_ms),
        );
        root.insert(
            "transitions".into(),
            Value::Array(
                self.transitions
                    .iter()
                    .map(|t| json!({"id": t.id, "name": t.name, "settings": t.settings}))
                    .collect(),
            ),
        );
        Value::Object(root)
    }

    pub fn save(&self, path: &Path) -> Result<(), CollectionError> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&self.to_json())?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    pub fn source(&self, name: &str) -> Option<&Source> {
        self.sources.iter().find(|s| s.name == name)
    }
    pub fn source_mut(&mut self, name: &str) -> Option<&mut Source> {
        self.sources.iter_mut().find(|s| s.name == name)
    }
    pub fn scene(&self, name: &str) -> Option<&Scene> {
        self.scenes.iter().find(|s| s.name == name)
    }
    pub fn scene_mut(&mut self, name: &str) -> Option<&mut Scene> {
        self.scenes.iter_mut().find(|s| s.name == name)
    }

    /// Size of a group (its settings cx / cy, kept up to date by resize_group).
    pub fn group_size(&self, name: &str) -> Option<(u32, u32)> {
        let s = self.source(name)?;
        Some((
            s.setting_i64("cx")?.max(0) as u32,
            s.setting_i64("cy")?.max(0) as u32,
        ))
    }

    /// libobs resize_group: fit a group to the boxes of its items. The items
    /// are moved so the top-left corner is at 0,0; returns that old corner
    /// (in group space) and the new size when anything changed, so the
    /// caller can move the group item to keep everything in place.
    pub fn resize_group(
        &mut self,
        group: &str,
        size_of: &dyn Fn(&SceneCollection, &str) -> (u32, u32),
    ) -> Option<(Vec2, (u32, u32))> {
        let sizes: Vec<(u32, u32)> = self
            .scene(group)?
            .items
            .iter()
            .map(|it| size_of(self, &it.source))
            .collect();
        let old = self.group_size(group);
        let sc = self.scene_mut(group)?;
        let (mut min, mut max) = (Vec2::new(f32::MAX, f32::MAX), Vec2::new(f32::MIN, f32::MIN));
        for (it, &(w, h)) in sc.items.iter_mut().zip(&sizes) {
            if it.needs_update(w, h) || it.box_scale == Vec2::ZERO {
                it.update_transform(w, h);
            }
            for c in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
                let p = it.box_transform.apply(Vec2::new(c.0, c.1));
                min = Vec2::new(min.x.min(p.x), min.y.min(p.y));
                max = Vec2::new(max.x.max(p.x), max.y.max(p.y));
            }
        }
        if sc.items.is_empty() {
            min = Vec2::ZERO;
            max = Vec2::ZERO;
        }
        let size = (
            (max.x - min.x).ceil().max(0.0) as u32,
            (max.y - min.y).ceil().max(0.0) as u32,
        );
        let moved = min.x.abs() > 0.001 || min.y.abs() > 0.001;
        if !moved && old == Some(size) {
            return None;
        }
        if moved {
            for (it, &(w, h)) in sc.items.iter_mut().zip(&sizes) {
                it.pos = Vec2::new(it.pos.x - min.x, it.pos.y - min.y);
                it.update_transform(w, h);
            }
        }
        if let Some(src) = self.source_mut(group) {
            src.settings.insert("cx".into(), size.0.into());
            src.settings.insert("cy".into(), size.1.into());
            src.settings.insert("custom_size".into(), true.into());
        }
        Some((min, size))
    }

    pub fn add_scene(&mut self, name: &str) {
        if self.scene(name).is_some() {
            return;
        }
        self.sources.push(Source::new("scene", name));
        self.scenes.push(Scene::new(name));
        self.scene_order.push(name.to_string());
        if self.current_scene.is_empty() {
            self.current_scene = name.to_string();
            self.current_program_scene = name.to_string();
        }
    }

    pub fn remove_scene(&mut self, name: &str) {
        self.scenes.retain(|s| s.name != name);
        self.sources.retain(|s| s.name != name);
        self.scene_order.retain(|s| s != name);
        for sc in &mut self.scenes {
            sc.items.retain(|i| i.source != name);
        }
    }

    /// OBSBasic::GroupItems: move items of `scene` into a new group source
    /// (placed where the first item was in the draw order). Items keep their
    /// canvas positions (the group item sits at 0,0 with scale 1).
    pub fn group_items(&mut self, scene: &str, ids: &[i64], group: &str) -> Option<i64> {
        if ids.is_empty() || self.source(group).is_some() {
            return None;
        }
        let sc = self.scene_mut(scene)?;
        let pos = sc.items.iter().position(|i| ids.contains(&i.id))?;
        let moved: Vec<SceneItem> = sc
            .items
            .iter()
            .filter(|i| ids.contains(&i.id))
            .cloned()
            .collect();
        sc.items.retain(|i| !ids.contains(&i.id));
        let gid = sc.next_id;
        sc.next_id += 1;
        let mut gi = SceneItem::new(gid, group);
        gi.last_width = u32::MAX;
        sc.items.insert(pos.min(sc.items.len()), gi);
        let mut g = Scene::new(group);
        for (n, mut it) in moved.into_iter().enumerate() {
            it.id = n as i64 + 1;
            it.last_width = u32::MAX;
            g.items.push(it);
        }
        g.next_id = g.items.len() as i64 + 1;
        self.sources.push(Source::new("group", group));
        self.scenes.push(g);
        Some(gid)
    }

    /// OBSBasic::UngroupItems: put a group's items back into `scene` with
    /// the group transform applied (position/scale), then delete the group.
    pub fn ungroup(&mut self, scene: &str, group_item: i64) -> bool {
        let Some(sc) = self.scene(scene) else {
            return false;
        };
        let Some(mut gi) = sc.items.iter().find(|i| i.id == group_item).cloned() else {
            return false;
        };
        let (gw, gh) = self.group_size(&gi.source).unwrap_or((0, 0));
        gi.update_transform(gw, gh);
        if !matches!(
            self.source(&gi.source).map(|s| s.kind),
            Some(SourceKind::Group)
        ) {
            return false;
        }
        let name = gi.source.clone();
        let children = self
            .scene(&name)
            .map(|g| g.items.clone())
            .unwrap_or_default();
        let sc = self.scene_mut(scene).unwrap();
        let pos = sc.items.iter().position(|i| i.id == group_item).unwrap();
        sc.items.remove(pos);
        for (k, mut it) in children.into_iter().enumerate() {
            leave_group(&mut it, &gi);
            it.id = sc.next_id;
            sc.next_id += 1;
            it.last_width = u32::MAX;
            sc.items.insert(pos + k, it);
        }
        // the group source goes away if no other scene uses it
        if !self
            .scenes
            .iter()
            .any(|s| s.items.iter().any(|i| i.source == name))
        {
            self.scenes.retain(|s| s.name != name);
            self.sources.retain(|s| s.name != name);
        }
        true
    }

    /// obs_scene_reorder_items2 for a drop: move items (top one first, as
    /// (scene or group name, item id)) into `dest`, right above its item
    /// `below` or to the bottom. Items entering or leaving a group keep
    /// their place on screen. Returns the items' new keys.
    pub fn move_items(&mut self, scene: &str, keys: &[(String, i64)], dest: &str, below: Option<i64>) -> Vec<(String, i64)> {
        let group_item = |c: &Self, g: &str| {
            let mut gi = c.scene(scene)?.items.iter().find(|i| i.source == g)?.clone();
            let (w, h) = c.group_size(g).unwrap_or((0, 0));
            gi.update_transform(w, h);
            Some(gi)
        };
        let mut moved = Vec::new();
        for (from, id) in keys {
            let gi = (from != dest && from != scene).then(|| group_item(self, from)).flatten();
            let Some(sc) = self.scene_mut(from) else { continue };
            let Some(i) = sc.items.iter().position(|i| i.id == *id) else { continue };
            let mut it = sc.items.remove(i);
            if let Some(g) = gi {
                leave_group(&mut it, &g);
            }
            moved.push((from.clone(), it));
        }
        let gi = (dest != scene).then(|| group_item(self, dest)).flatten();
        let Some(sc) = self.scene_mut(dest) else { return Vec::new() };
        let mut at = below.and_then(|b| sc.items.iter().position(|i| i.id == b)).map_or(0, |i| i + 1);
        let mut out = Vec::new();
        for (from, mut it) in moved.into_iter().rev() {
            if from != dest {
                if let Some(g) = &gi {
                    enter_group(&mut it, g);
                }
                if sc.items.iter().any(|i| i.id == it.id) {
                    it.id = sc.next_id;
                }
                sc.next_id = sc.next_id.max(it.id + 1);
            }
            it.last_width = u32::MAX;
            out.insert(0, (dest.to_string(), it.id));
            sc.items.insert(at, it);
            at += 1;
        }
        out
    }

    /// Rename a source and update every scene item that references it.
    pub fn rename_source(&mut self, old: &str, new: &str) -> bool {
        if self.source(new).is_some() {
            return false;
        }
        let Some(src) = self.source_mut(old) else {
            return false;
        };
        src.name = new.to_string();
        for sc in &mut self.scenes {
            if sc.name == old {
                sc.name = new.to_string();
            }
            for it in &mut sc.items {
                if it.source == old {
                    it.source = new.to_string();
                }
            }
        }
        for n in &mut self.scene_order {
            if n == old {
                *n = new.to_string();
            }
        }
        for n in [&mut self.current_scene, &mut self.current_program_scene] {
            if n == old {
                *n = new.to_string();
            }
        }
        true
    }

    /// A fresh collection like OBS' first run: one empty "Scene".
    pub fn new_default(name: &str) -> Self {
        let mut c = SceneCollection {
            name: name.to_string(),
            current_transition: "Fade".into(),
            transition_duration_ms: 300,
            transitions: vec![
                Transition {
                    id: "cut_transition".into(),
                    name: "Cut".into(),
                    settings: Map::new(),
                },
                Transition {
                    id: "fade_transition".into(),
                    name: "Fade".into(),
                    settings: Map::new(),
                },
            ],
            ..Default::default()
        };
        c.add_scene("Scene");
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "name": "Untitled",
      "current_scene": "Scene",
      "current_program_scene": "Scene",
      "scene_order": [{"name": "Scene"}],
      "current_transition": "Fade",
      "transition_duration": 300,
      "modules": {"auto-scene-switcher": {"active": false}},
      "sources": [
        {"id": "scene", "versioned_id": "scene", "name": "Scene", "uuid": "u-scene",
         "settings": {"id_counter": 3, "items": [
            {"name": "Display", "source_uuid": "u-disp", "id": 1, "visible": true, "locked": false,
             "rot": 0.0, "align": 5, "pos": {"x": 0.0, "y": 0.0}, "scale": {"x": 1.0, "y": 1.0},
             "bounds_type": 0, "bounds_align": 0, "bounds": {"x": 0.0, "y": 0.0},
             "crop_left": 0, "crop_top": 0, "crop_right": 0, "crop_bottom": 0, "scale_filter": "disable"},
            {"name": "Mic", "source_uuid": "u-mic", "id": 2, "visible": true}
         ]}, "mixers": 0, "filters": []},
        {"id": "monitor_capture", "versioned_id": "monitor_capture", "name": "Display", "uuid": "u-disp",
         "settings": {"monitor_id": "\\\\?\\DISPLAY#1", "capture_cursor": true, "method": 2},
         "volume": 1.0, "muted": false, "mixers": 255, "private_settings": {}},
        {"id": "wasapi_input_capture", "versioned_id": "wasapi_input_capture", "name": "Mic", "uuid": "u-mic",
         "settings": {"device_id": "default"}, "volume": 0.5, "muted": true, "mixers": 1, "sync": 20000000,
         "filters": [{"id": "noise_suppress_filter_v2", "name": "Noise", "enabled": true, "settings": {"method": "rnnoise"}}]}
      ],
      "transitions": [],
      "DesktopAudioDevice1": {"id": "wasapi_output_capture", "name": "Desktop Audio", "uuid": "u-desk",
        "settings": {"device_id": "default"}, "volume": 0.8, "mixers": 255}
    }"#;

    #[test]
    fn load_obs_collection() {
        let c = SceneCollection::from_json(SAMPLE).unwrap();
        assert_eq!(c.scenes.len(), 1);
        let sc = c.scene("Scene").unwrap();
        assert_eq!(sc.items.len(), 2);
        assert_eq!(sc.next_id, 3);
        let mic = c.source("Mic").unwrap();
        assert!(mic.muted && mic.has_audio());
        assert_eq!(mic.sync, 20_000_000);
        assert_eq!(mic.filters[0].id, "noise_suppress_filter_v2");
        assert!(c
            .source("Display")
            .unwrap()
            .extra
            .contains_key("private_settings"));
        assert_eq!(c.global_audio.len(), 1);
        assert_eq!(c.global_audio[0].1.name, "Desktop Audio");
        assert!(!c.extra.contains_key("DesktopAudioDevice1"));
        let j = c.to_json();
        assert_eq!(
            j.pointer("/DesktopAudioDevice1/volume")
                .and_then(|v| v.as_f64()),
            Some(0.800000011920929)
        );
    }

    #[test]
    fn roundtrip_preserves_unknown() {
        let c = SceneCollection::from_json(SAMPLE).unwrap();
        let j = c.to_json();
        assert!(j.pointer("/modules/auto-scene-switcher").is_some());
        let c2 = SceneCollection::from_json(&j.to_string()).unwrap();
        assert_eq!(c2.scene("Scene").unwrap().items.len(), 2);
        assert_eq!(c2.source("Display").unwrap().setting_i64("method"), Some(2));
    }

    #[test]
    fn rename_updates_items() {
        let mut c = SceneCollection::from_json(SAMPLE).unwrap();
        assert!(c.rename_source("Display", "Screen"));
        assert_eq!(c.scene("Scene").unwrap().items[0].source, "Screen");
    }

    #[test]
    fn group_and_ungroup_keep_positions() {
        let mut c = SceneCollection::new_default("t");
        let sc = c.current_scene.clone();
        c.sources.push(Source::new("color_source_v3", "A"));
        c.sources.push(Source::new("color_source_v3", "B"));
        let (a, b) = {
            let s = c.scene_mut(&sc).unwrap();
            let a = s.add("A").id;
            s.item_mut(a).unwrap().pos = crate::Vec2::new(100.0, 50.0);
            let b = s.add("B").id;
            (a, b)
        };
        let g = c.group_items(&sc, &[a, b], "Group").unwrap();
        assert_eq!(c.scene(&sc).unwrap().items.len(), 1);
        assert_eq!(c.scene("Group").unwrap().items.len(), 2);
        assert!(matches!(c.source("Group").unwrap().kind, SourceKind::Group));
        c.scene_mut(&sc).unwrap().item_mut(g).unwrap().pos = crate::Vec2::new(10.0, 0.0);
        assert!(c.ungroup(&sc, g));
        let s = c.scene(&sc).unwrap();
        assert_eq!(s.items.len(), 2);
        assert_eq!(s.items[0].source, "A");
        assert_eq!(s.items[0].pos, crate::Vec2::new(110.0, 50.0));
        assert!(c.source("Group").is_none());
    }

    #[test]
    fn group_resizes_to_items() {
        let mut c = SceneCollection::default();
        c.add_scene("S");
        c.sources.push(Source::new("group", "G"));
        c.scenes.push(Scene::new("G"));
        for (id, x, y) in [(1, 100.0, 50.0), (2, 300.0, 250.0)] {
            let mut it = SceneItem::new(id, "Img");
            it.pos = Vec2::new(x, y);
            c.scene_mut("G").unwrap().items.push(it);
        }
        let size = |_: &SceneCollection, _: &str| (50u32, 40u32);
        let (min, sz) = c.resize_group("G", &size).unwrap();
        assert_eq!((min.x, min.y), (100.0, 50.0));
        assert_eq!(sz, (250, 240));
        let g = c.scene("G").unwrap();
        assert_eq!((g.items[0].pos.x, g.items[0].pos.y), (0.0, 0.0));
        assert_eq!((g.items[1].pos.x, g.items[1].pos.y), (200.0, 200.0));
        assert_eq!(c.group_size("G"), Some((250, 240)));
        assert!(c.resize_group("G", &size).is_none());
    }

    #[test]
    fn moving_items_in_and_out_of_a_group_keeps_their_place() {
        let mut c = SceneCollection::new_default("t");
        let sc = c.current_scene.clone();
        for n in ["a", "b", "x"] {
            c.sources.push(Source::new("color_source_v3", n));
            c.scene_mut(&sc).unwrap().add(n);
        }
        let ids: Vec<i64> = c.scene(&sc).unwrap().items.iter().map(|i| i.id).collect();
        let gid = c.group_items(&sc, &ids[..1], "g").unwrap();
        for (k, v) in [("cx", 100), ("cy", 50)] {
            c.source_mut("g").unwrap().settings.insert(k.into(), v.into());
        }
        let g = c.scene_mut(&sc).unwrap().item_mut(gid).unwrap();
        g.pos = Vec2::new(30.0, 40.0);
        g.scale = Vec2::new(2.0, 2.0);
        g.rot = 90.0;
        let b = c.scene_mut(&sc).unwrap().item_mut(ids[1]).unwrap();
        b.pos = Vec2::new(10.0, 20.0);
        let k = c.move_items(&sc, &[(sc.clone(), ids[1])], "g", None);
        assert_eq!(k.len(), 1);
        assert_eq!(c.scene("g").unwrap().items[0].source, "b");
        assert_eq!(c.scene("g").unwrap().items.len(), 2);
        assert_ne!(c.scene("g").unwrap().items[0].id, c.scene("g").unwrap().items[1].id);
        // back out, above x (the top item)
        let k = c.move_items(&sc, &k, &sc, Some(ids[2]));
        let top = c.scene(&sc).unwrap().items.last().unwrap();
        assert_eq!((top.source.as_str(), top.id), ("b", k[0].1));
        assert!((top.pos.x - 10.0).abs() < 0.01 && (top.pos.y - 20.0).abs() < 0.01);
        assert!((top.scale.x - 1.0).abs() < 0.001 && top.rot.abs() < 0.001);
    }
}
