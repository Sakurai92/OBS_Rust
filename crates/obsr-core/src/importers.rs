//! Scene collection importers (obs-frontend importers): Streamlabs Desktop
//! (SLOBS) scene collection JSON converted to the OBS format, which
//! `SceneCollection::from_json` then loads.

use serde_json::{json, Map, Value};

/// SLOBS lists are either arrays or `{ "items": [...] }`.
fn items(v: Option<&Value>) -> Vec<Value> {
    match v {
        Some(Value::Array(a)) => a.clone(),
        Some(Value::Object(o)) => o.get("items").and_then(|x| x.as_array()).cloned().unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// True when the JSON looks like a Streamlabs Desktop collection.
pub fn is_slobs(root: &Value) -> bool {
    root.get("sources").map(|s| s.is_object()).unwrap_or(false)
        && root.get("scenes").map(|s| s.is_object()).unwrap_or(false)
}

/// Convert a Streamlabs Desktop scene collection (slobs.cpp importer).
pub fn slobs_to_obs(root: &Value, name: &str) -> Value {
    let st = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let num = |v: &Value, k: &str, d: f64| v.get(k).and_then(|x| x.as_f64()).unwrap_or(d);
    let mut id_to_name: Map<String, Value> = Map::new();
    let srcs = items(root.get("sources"));
    let scenes = items(root.get("scenes"));
    for s in srcs.iter().chain(scenes.iter()) {
        id_to_name.insert(st(s, "id"), st(s, "name").into());
    }
    let mut out_sources: Vec<Value> = Vec::new();
    let mut root_out = Map::new();
    for s in &srcs {
        let filters: Vec<Value> = items(s.get("filters"))
            .iter()
            .map(|f| {
                json!({
                    "id": st(f, "type"),
                    "name": st(f, "name"),
                    "enabled": f.get("visible").and_then(|x| x.as_bool()).unwrap_or(true),
                    "settings": f.get("settings").cloned().unwrap_or(json!({})),
                })
            })
            .collect();
        let sync = s
            .get("syncOffset")
            .map(|o| (num(o, "sec", 0.0) * 1e9 + num(o, "nsec", 0.0)) as i64)
            .unwrap_or(0);
        let mut v = json!({
            "id": st(s, "type"),
            "versioned_id": st(s, "type"),
            "name": st(s, "name"),
            "settings": s.get("settings").cloned().unwrap_or(json!({})),
            "volume": num(s, "volume", 1.0),
            "muted": s.get("muted").and_then(|x| x.as_bool()).unwrap_or(false),
            "sync": sync,
            "monitoring_type": s.get("monitoringType").and_then(|x| x.as_i64()).unwrap_or(0),
            "filters": filters,
        });
        if s.get("mixerHidden").and_then(|x| x.as_bool()).unwrap_or(false) {
            v["private_settings"] = json!({"mixer_hidden": true});
        }
        // channel 1-6: global audio devices
        let ch = s.get("channel").and_then(|x| x.as_i64()).unwrap_or(0);
        let key = match ch {
            1 => Some("DesktopAudioDevice1".to_string()),
            2 => Some("DesktopAudioDevice2".to_string()),
            3..=6 => Some(format!("AuxAudioDevice{}", ch - 2)),
            _ => None,
        };
        match key {
            Some(k) => {
                root_out.insert(k, v);
            }
            None => out_sources.push(v),
        }
    }
    let mut order = Vec::new();
    for sc in &scenes {
        let n = st(sc, "name");
        order.push(json!({"name": n}));
        let list = sc.get("sceneItems").or_else(|| sc.get("nodes"));
        let mut its = Vec::new();
        for (k, it) in items(list).iter().enumerate() {
            let sid = st(it, "sourceId");
            let Some(src_name) = id_to_name.get(&sid).and_then(|x| x.as_str()) else { continue };
            let crop = it.get("crop").cloned().unwrap_or(json!({}));
            its.push(json!({
                "id": k as i64 + 1,
                "name": src_name,
                "visible": it.get("visible").and_then(|x| x.as_bool()).unwrap_or(true),
                "locked": it.get("locked").and_then(|x| x.as_bool()).unwrap_or(false),
                "rot": num(it, "rotation", 0.0),
                "align": 5,
                "pos": {"x": num(it, "x", 0.0), "y": num(it, "y", 0.0)},
                "scale": {"x": num(it, "scaleX", 1.0), "y": num(it, "scaleY", 1.0)},
                "crop_left": num(&crop, "left", 0.0) as i64,
                "crop_top": num(&crop, "top", 0.0) as i64,
                "crop_right": num(&crop, "right", 0.0) as i64,
                "crop_bottom": num(&crop, "bottom", 0.0) as i64,
                "bounds_type": 0,
            }));
        }
        let next = its.len() as i64 + 1;
        out_sources.push(json!({
            "id": "scene",
            "versioned_id": "scene",
            "name": n,
            "settings": {"items": its, "id_counter": next},
        }));
    }
    let first = order.first().and_then(|o| o["name"].as_str()).unwrap_or("").to_string();
    root_out.insert("name".into(), name.into());
    root_out.insert("sources".into(), out_sources.into());
    root_out.insert("scene_order".into(), order.into());
    root_out.insert("current_scene".into(), first.clone().into());
    root_out.insert("current_program_scene".into(), first.into());
    root_out.insert("current_transition".into(), "フェード".into());
    root_out.insert("transition_duration".into(), 300.into());
    Value::Object(root_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_slobs_collection() {
        let j = json!({
            "sources": {"items": [
                {"id": "s1", "name": "Cam", "type": "dshow_input", "settings": {}},
                {"id": "a1", "name": "Desktop", "type": "wasapi_output_capture", "channel": 1, "settings": {}},
                {"id": "t1", "name": "Title", "type": "text_gdiplus", "settings": {"text": "hi"},
                 "filters": {"items": [{"name": "C", "type": "color_filter", "visible": false}]}}
            ]},
            "scenes": {"items": [
                {"id": "sc1", "name": "Main", "sceneItems": [
                    {"sourceId": "s1", "x": 10, "y": 20, "scaleX": 0.5, "scaleY": 0.5, "crop": {"left": 4}},
                    {"sourceId": "t1", "visible": false}
                ]}
            ]}
        });
        assert!(is_slobs(&j));
        let o = slobs_to_obs(&j, "Imported");
        let c = crate::collection::SceneCollection::from_json(&o.to_string()).unwrap();
        assert_eq!(c.name, "Imported");
        assert_eq!(c.global_audio.len(), 1);
        let sc = c.scene("Main").unwrap();
        assert_eq!(sc.items.len(), 2);
        assert_eq!(sc.items[0].pos.x, 10.0);
        assert_eq!(sc.items[0].crop.left, 4);
        assert!(!sc.items[1].visible);
        assert!(!c.source("Title").unwrap().filters[0].enabled);
    }
}
