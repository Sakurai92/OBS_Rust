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

fn item_json(it: &crate::SceneItem) -> Value {
    json!({
        "id": it.id, "source": it.source, "visible": it.visible, "locked": it.locked,
        "pos": [it.pos.x, it.pos.y], "scale": [it.scale.x, it.scale.y], "rot": it.rot,
    })
}

pub fn dispatch(host: &dyn FrontendHost, name: &str, a: &[Value]) -> Value {
    match name {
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
            let src = c
                .source(&n0)
                .or_else(|| c.global_audio.iter().map(|(_, x)| x).find(|x| x.name == n0));
            match src {
                Some(x) => json!({
                    "id": x.id, "versioned_id": x.versioned_id, "settings": x.settings,
                    "enabled": x.enabled, "muted": x.muted, "volume": x.volume,
                    "is_scene": c.scene(&n0).is_some(),
                }),
                None => Value::Null,
            }
        }
        "source_update" | "source_set" => {
            let n0 = s(a, 0);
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
                    _ => {}
                }
                i.last_width = u32::MAX;
            }
            Value::Null
        }
        _ => json!({"error": format!("unknown call {name}")}),
    }
}
