//! Language-neutral frontend API used by Python scripts (and usable by any
//! other binding): `dispatch(host, name, args)` with JSON in and out.
//! Handles are plain names (sources, scenes) and [scene, id] (scene items).

use crate::scripting::FrontendHost;
use crate::SceneCollection;
use serde_json::{json, Value};

fn s(args: &[Value], i: usize) -> String {
    args.get(i)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}
fn n(args: &[Value], i: usize) -> f64 {
    args.get(i).and_then(|v| v.as_f64()).unwrap_or(0.0)
}

fn find_item(
    c: &SceneCollection,
    scene: &str,
    name: &str,
    rec: bool,
    d: u32,
) -> Option<(String, i64)> {
    if d > 8 {
        return None;
    }
    let sc = c.scene(scene)?;
    if let Some(i) = sc.items.iter().find(|i| i.source == name) {
        return Some((scene.to_string(), i.id));
    }
    if !rec {
        return None;
    }
    sc.items
        .iter()
        .find_map(|i| find_item(c, &i.source, name, true, d + 1))
}

fn scale_filter_obs(f: crate::scene::ScaleFilter) -> i64 {
    use crate::scene::ScaleFilter::*;
    match f {
        Disable => 0,
        Point => 1,
        Bicubic => 2,
        Bilinear => 3,
        Lanczos => 4,
        Area => 5,
    }
}
fn scale_filter_from(v: i64) -> crate::scene::ScaleFilter {
    use crate::scene::ScaleFilter::*;
    match v {
        1 => Point,
        2 => Bicubic,
        3 => Bilinear,
        4 => Lanczos,
        5 => Area,
        _ => Disable,
    }
}
fn blend_from(v: i64) -> crate::scene::BlendType {
    use crate::scene::BlendType::*;
    match v {
        1 => Additive,
        2 => Subtract,
        3 => Screen,
        4 => Multiply,
        5 => Lighten,
        6 => Darken,
        _ => Normal,
    }
}

fn item_json(it: &crate::SceneItem) -> Value {
    json!({
        "id": it.id, "source": it.source, "visible": it.visible, "locked": it.locked,
        "pos": [it.pos.x, it.pos.y], "scale": [it.scale.x, it.scale.y], "rot": it.rot,
        "alignment": it.align.0, "bounds_type": it.bounds_type as i64,
        "bounds_alignment": it.bounds_align.0, "bounds": [it.bounds.x, it.bounds.y],
        "crop_to_bounds": it.crop_to_bounds,
        "crop": [it.crop.left, it.crop.top, it.crop.right, it.crop.bottom],
        "scale_filter": scale_filter_obs(it.scale_filter), "blend": it.blend as i64,
        "private_settings": it.extra.get("private_settings").cloned().unwrap_or(json!({})),
    })
}

/// "parent\u{1f}filter" handle used for filters (filters are sources in OBS).
fn split_filter(n: &str) -> Option<(&str, &str)> {
    n.split_once('\u{1f}')
}

fn any_source<'a>(c: &'a mut SceneCollection, n: &str) -> Option<&'a mut crate::Source> {
    if c.source(n).is_some() {
        c.source_mut(n)
    } else {
        c.global_audio
            .iter_mut()
            .map(|(_, x)| x)
            .find(|x| x.name == n)
    }
}

pub fn dispatch(host: &dyn FrontendHost, name: &str, a: &[Value]) -> Value {
    match name {
        "load_image" => match crate::script_gfx::load_image(&s(a, 0)) {
            Some((i, w, h)) => json!([i, w, h]),
            None => Value::Null,
        },
        "free_image" => {
            crate::script_gfx::free_image(a.first().and_then(|v| v.as_i64()).unwrap_or(0));
            Value::Null
        }
        "output_active" => json!(host.output_active(&s(a, 0))),
        "output_set" => {
            host.output_set(
                &s(a, 0),
                a.get(1).and_then(|v| v.as_bool()).unwrap_or(false),
            );
            Value::Null
        }
        "replay_save" => {
            host.replay_save();
            Value::Null
        }
        "studio_mode" => json!(host.studio_mode()),
        "set_current_scene" => {
            let sc = s(a, 0);
            let exists = host.collection().scene(&sc).is_some();
            if exists {
                if !host.studio_mode() {
                    host.collection().current_scene = sc.clone();
                }
                host.set_program_scene(&sc);
            }
            Value::Null
        }
        _ => {
            if let Some(v) = host.call(name, a) {
                return v;
            }
            let mut c = host.collection();
            let studio = name == "preview_scene" && host.studio_mode();
            collection_call(&mut c, name, a, studio)
        }
    }
}

fn collection_call(c: &mut SceneCollection, name: &str, a: &[Value], studio: bool) -> Value {
    match name {
        "source_exists" => {
            let n0 = s(a, 0);
            json!(c.source(&n0).is_some() || c.global_audio.iter().any(|(_, x)| x.name == n0))
        }
        "source_info" => {
            let n0 = s(a, 0);
            if let Some((p, f)) = split_filter(&n0) {
                return c
                    .source(p)
                    .and_then(|x| x.filters.iter().find(|x| x.name == f))
                    .map(|x| {
                        json!({"id": x.id, "versioned_id": x.id, "settings": x.settings,
                        "enabled": x.enabled, "muted": false, "volume": 1.0, "is_scene": false,
                        "is_filter": true, "parent": p})
                    })
                    .unwrap_or(Value::Null);
            }
            let src = c
                .source(&n0)
                .or_else(|| c.global_audio.iter().map(|(_, x)| x).find(|x| x.name == n0));
            match src {
                Some(x) => json!({
                    "id": x.id, "versioned_id": x.versioned_id, "settings": x.settings,
                    "enabled": x.enabled, "muted": x.muted, "volume": x.volume,
                    "is_scene": c.scene(&n0).is_some() && x.kind == crate::SourceKind::Scene,
                    "is_group": x.kind == crate::SourceKind::Group,
                    "uuid": x.uuid, "mixers": x.mixers, "balance": x.balance,
                    "sync": x.sync, "monitoring_type": x.monitoring_type,
                    "flags": x.extra.get("flags").cloned().unwrap_or(json!(0)),
                    "filters": x.filters.iter().map(|f| f.name.clone()).collect::<Vec<_>>(),
                    "private_settings": x.extra.get("private_settings").cloned().unwrap_or(json!({})),
                    "width": x.setting_i64("width"), "height": x.setting_i64("height"),
                }),
                None => Value::Null,
            }
        }
        "source_update" | "source_set" => {
            let n0 = s(a, 0);
            if let Some((p, f)) = split_filter(&n0) {
                let (p, f) = (p.to_string(), f.to_string());
                if let Some(x) =
                    any_source(c, &p).and_then(|x| x.filters.iter_mut().find(|x| x.name == f))
                {
                    if name == "source_update" {
                        if let Some(o) = a.get(1).and_then(|v| v.as_object()) {
                            x.settings.extend(o.clone());
                        }
                    } else if s(a, 1) == "enabled" {
                        x.enabled = a.get(2).and_then(|v| v.as_bool()).unwrap_or(true);
                    } else if s(a, 1) == "name" {
                        x.name = s(a, 2);
                    }
                }
                return Value::Null;
            }
            let src = if c.source(&n0).is_some() {
                c.source_mut(&n0)
            } else {
                c.global_audio
                    .iter_mut()
                    .map(|(_, x)| x)
                    .find(|x| x.name == n0)
            };
            if let Some(x) = src {
                if name == "source_update" {
                    if let Some(o) = a.get(1).and_then(|v| v.as_object()) {
                        for (k, v) in o {
                            x.settings.insert(k.clone(), v.clone());
                        }
                    }
                } else {
                    let v = a.get(2).cloned().unwrap_or(Value::Null);
                    match s(a, 1).as_str() {
                        "enabled" => x.enabled = v.as_bool().unwrap_or(true),
                        "muted" => x.muted = v.as_bool().unwrap_or(false),
                        "volume" => x.volume = v.as_f64().unwrap_or(1.0) as f32,
                        "mixers" => x.mixers = v.as_u64().unwrap_or(0) as u32,
                        "balance" => x.balance = v.as_f64().unwrap_or(0.5) as f32,
                        "sync" => x.sync = v.as_i64().unwrap_or(0),
                        "monitoring_type" => x.monitoring_type = if v.as_i64().unwrap_or(0) != 0 { 2 } else { 0 },
                        "private_settings" => {
                            x.extra.insert("private_settings".into(), v);
                        }
                        "settings_reset" => {
                            x.settings = v.as_object().cloned().unwrap_or_default();
                        }
                        _ => {}
                    }
                }
            }
            Value::Null
        }
        "enum_sources" => json!(c
            .sources
            .iter()
            .filter(|x| !matches!(x.kind, crate::SourceKind::Scene | crate::SourceKind::Group))
            .map(|x| x.name.clone())
            .collect::<Vec<_>>()),
        "scene_names" => json!(c.scene_order),
        "current_scene" => json!(c.current_program_scene),
        "preview_scene" => {
            if studio {
                json!(c.current_scene)
            } else {
                Value::Null
            }
        }
        "set_preview_scene" => {
            let sc = s(a, 0);
            if c.scene(&sc).is_some() {
                c.current_scene = sc;
            }
            Value::Null
        }
        "scene_items" => {
            let sc = s(a, 0);
            json!(c
                .scene(&sc)
                .map(|x| x.items.iter().map(item_json).collect::<Vec<_>>())
                .unwrap_or_default())
        }
        "find_item" => {
            let rec = a.get(2).and_then(|v| v.as_bool()).unwrap_or(false);
            match find_item(c, &s(a, 0), &s(a, 1), rec, 0) {
                Some((sc, id)) => json!([sc, id]),
                None => Value::Null,
            }
        }
        "item_get" => {
            let sc = s(a, 0);
            let id = n(a, 1) as i64;
            c.scene(&sc)
                .and_then(|x| x.items.iter().find(|i| i.id == id))
                .map(item_json)
                .unwrap_or(Value::Null)
        }
        "item_set" => {
            let sc = s(a, 0);
            let id = n(a, 1) as i64;
            let field = s(a, 2);
            let v = a.get(3).cloned().unwrap_or(Value::Null);
            if let Some(i) = c.scene_mut(&sc).and_then(|x| x.item_mut(id)) {
                let pair = |v: &Value| {
                    let arr = v.as_array().cloned().unwrap_or_default();
                    crate::Vec2::new(
                        arr.first().and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                        arr.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                    )
                };
                match field.as_str() {
                    "visible" => i.visible = v.as_bool().unwrap_or(true),
                    "locked" => i.locked = v.as_bool().unwrap_or(false),
                    "rot" => i.rot = v.as_f64().unwrap_or(0.0) as f32,
                    "pos" => i.pos = pair(&v),
                    "scale" => i.scale = pair(&v),
                    "alignment" => i.align = crate::Align(v.as_u64().unwrap_or(5) as u32),
                    "bounds_type" => {
                        i.bounds_type = crate::BoundsType::from_i64(v.as_i64().unwrap_or(0))
                    }
                    "bounds_alignment" => {
                        i.bounds_align = crate::Align(v.as_u64().unwrap_or(0) as u32)
                    }
                    "bounds" => i.bounds = pair(&v),
                    "crop_to_bounds" => i.crop_to_bounds = v.as_bool().unwrap_or(false),
                    "crop" => {
                        let g = |k: usize| v.get(k).and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                        i.crop = crate::Crop {
                            left: g(0),
                            top: g(1),
                            right: g(2),
                            bottom: g(3),
                        };
                    }
                    "scale_filter" => i.scale_filter = scale_filter_from(v.as_i64().unwrap_or(0)),
                    "blend" => i.blend = blend_from(v.as_i64().unwrap_or(0)),
                    "private_settings" => {
                        i.extra.insert("private_settings".into(), v);
                    }
                    _ => {}
                }
                i.last_width = u32::MAX;
            }
            Value::Null
        }
        "source_by_uuid" => {
            let u = s(a, 0);
            c.sources
                .iter()
                .chain(c.global_audio.iter().map(|(_, x)| x))
                .find(|x| x.uuid == u)
                .map(|x| json!(x.name))
                .unwrap_or(Value::Null)
        }
        "source_create" => {
            // obs_source_create(id, name, settings): a free-standing source
            let (id, mut nm) = (s(a, 0), s(a, 1));
            let base = nm.clone();
            let mut k = 2;
            while c.source(&nm).is_some() {
                nm = format!("{base} {k}");
                k += 1;
            }
            let mut src = crate::Source::new(&id, &nm);
            if let Some(o) = a.get(2).and_then(|v| v.as_object()) {
                src.settings = o.clone();
            }
            if id == "scene" {
                c.add_scene(&nm);
                if let Some(x) = c.source_mut(&nm) {
                    x.settings.extend(src.settings);
                }
            } else {
                c.sources.push(src);
            }
            json!(nm)
        }
        "source_remove" => {
            let n0 = s(a, 0);
            if let Some((p, f)) = split_filter(&n0) {
                let f = f.to_string();
                if let Some(x) = any_source(c, p) {
                    x.filters.retain(|x| x.name != f);
                }
            } else if c.scene(&n0).is_some() {
                c.remove_scene(&n0);
            } else {
                c.sources.retain(|x| x.name != n0);
                for sc in &mut c.scenes {
                    sc.items.retain(|i| i.source != n0);
                }
            }
            Value::Null
        }
        "source_rename" => json!(c.rename_source(&s(a, 0), &s(a, 1))),
        "filter_add" => {
            // obs_source_filter_add(parent, filter): filter created with obs_source_create
            let (p, f) = (s(a, 0), s(a, 1));
            let made = c.source(&f).cloned();
            if let (Some(fs), Some(ps)) = (made, any_source(c, &p)) {
                if !ps.filters.iter().any(|x| x.name == fs.name) {
                    ps.filters.push(crate::source::Filter {
                        id: fs.id.clone(),
                        name: fs.name.clone(),
                        enabled: true,
                        settings: fs.settings.clone(),
                    });
                }
                c.sources.retain(|x| x.name != fs.name);
            }
            Value::Null
        }
        "filter_set_order" => {
            // OBS_ORDER_MOVE_UP 0 / DOWN 1 / TOP 2 / BOTTOM 3
            let n0 = s(a, 0);
            if let Some((p, f)) = split_filter(&n0) {
                let f = f.to_string();
                if let Some(x) = any_source(c, p) {
                    if let Some(i) = x.filters.iter().position(|x| x.name == f) {
                        let last = x.filters.len() - 1;
                        let j = match n(a, 1) as i64 {
                            0 => i.saturating_sub(1),
                            1 => (i + 1).min(last),
                            2 => 0,
                            _ => last,
                        };
                        let it = x.filters.remove(i);
                        x.filters.insert(j, it);
                    }
                }
            }
            Value::Null
        }
        "scene_add" => {
            // obs_scene_add(scene, source) -> new item id
            let (sc, src) = (s(a, 0), s(a, 1));
            if c.source(&src).is_none() && !c.global_audio.iter().any(|(_, x)| x.name == src) {
                return Value::Null;
            }
            match c.scene_mut(&sc) {
                Some(x) => json!(x.add(src).id),
                None => Value::Null,
            }
        }
        "item_remove" => {
            let sc = s(a, 0);
            if let Some(x) = c.scene_mut(&sc) {
                x.remove(n(a, 1) as i64);
            }
            Value::Null
        }
        "item_order" => {
            // obs_sceneitem_set_order (0 up, 1 down, 2 top, 3 bottom) and
            // set_order_position; index 0 is the bottom item, like OBS
            let (sc, id, how) = (s(a, 0), n(a, 1) as i64, s(a, 2));
            let v = n(a, 3) as i64;
            if let Some(x) = c.scene_mut(&sc) {
                if let Some(i) = x.items.iter().position(|it| it.id == id) {
                    let last = x.items.len() - 1;
                    let j = if how == "position" {
                        (v.max(0) as usize).min(last)
                    } else {
                        match v {
                            0 => (i + 1).min(last),
                            1 => i.saturating_sub(1),
                            2 => last,
                            _ => 0,
                        }
                    };
                    let it = x.items.remove(i);
                    x.items.insert(j, it);
                }
            }
            Value::Null
        }
        "item_index" => {
            let sc = s(a, 0);
            let id = n(a, 1) as i64;
            json!(c
                .scene(&sc)
                .and_then(|x| x.items.iter().position(|i| i.id == id))
                .map(|p| p as i64)
                .unwrap_or(-1))
        }
        "transitions" => json!({
            "list": std::iter::once("Fade".to_string()).chain(std::iter::once("Cut".to_string()))
                .chain(c.transitions.iter().map(|t| t.name.clone()).filter(|n| n != "Fade" && n != "Cut"))
                .collect::<Vec<_>>(),
            "current": c.current_transition,
            "duration": c.transition_duration_ms,
        }),
        "set_transition" => {
            let t = s(a, 0);
            c.current_transition = t;
            Value::Null
        }
        "set_transition_duration" => {
            c.transition_duration_ms = n(a, 0).max(0.0) as u32;
            Value::Null
        }
        "groups" => json!(c
            .sources
            .iter()
            .filter(|x| x.kind == crate::SourceKind::Group)
            .map(|x| x.name.clone())
            .collect::<Vec<_>>()),
        _ => json!({"error": format!("unknown call {name}")}),
    }
}
