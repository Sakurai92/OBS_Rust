//! Scene collection importers, ported from obs-studio frontend/importers:
//! `sl.cpp` (Streamlabs Desktop) and the shared `TranslateOSStudio` /
//! `TranslatePaths` of `studio.cpp` (applied to every import).

use serde_json::{json, Map, Value};

// ------------------------------------------------------------ sl.cpp

/// SLImporter::Check: Streamlabs collections are `{"nodeType": "RootNode"}`.
pub fn is_slobs(root: &Value) -> bool {
    root.get("nodeType").and_then(|v| v.as_str()) == Some("RootNode")
}

fn translate_key(k: &str) -> String {
    if k.is_empty() {
        return "IGNORE".into();
    }
    if k.starts_with("Numpad") && k.len() == 7 {
        return format!("OBS_KEY_NUM{}", &k[6..]);
    } else if let Some(r) = k.strip_prefix("Key") {
        return format!("OBS_KEY_{r}");
    } else if let Some(r) = k.strip_prefix("Digit") {
        return format!("OBS_KEY_{r}");
    } else if k.starts_with('F') && k.len() < 4 {
        return format!("OBS_KEY_{k}");
    }
    let t = match k {
        "Backquote" => "OBS_KEY_ASCIITILDE",
        "Backspace" => "OBS_KEY_BACKSPACE",
        "Tab" => "OBS_KEY_TAB",
        "Space" => "OBS_KEY_SPACE",
        "Period" => "OBS_KEY_PERIOD",
        "Slash" => "OBS_KEY_SLASH",
        "Backslash" => "OBS_KEY_BACKSLASH",
        "Minus" => "OBS_KEY_MINUS",
        "Comma" => "OBS_KEY_COMMA",
        "Plus" => "OBS_KEY_PLUS",
        "Quote" => "OBS_KEY_APOSTROPHE",
        "Semicolon" => "OBS_KEY_SEMICOLON",
        "NumpadSubtract" => "OBS_KEY_NUMMINUS",
        "NumpadAdd" => "OBS_KEY_NUMPLUS",
        "NumpadDecimal" => "OBS_KEY_NUMPERIOD",
        "NumpadDivide" => "OBS_KEY_NUMSLASH",
        "NumpadMultiply" => "OBS_KEY_NUMASTERISK",
        "Enter" => "OBS_KEY_RETURN",
        "CapsLock" => "OBS_KEY_CAPSLOCK",
        "NumLock" => "OBS_KEY_NUMLOCK",
        "ScrollLock" => "OBS_KEY_SCROLLLOCK",
        "Pause" => "OBS_KEY_PAUSE",
        "Insert" => "OBS_KEY_INSERT",
        "Home" => "OBS_KEY_HOME",
        "End" => "OBS_KEY_END",
        "Escape" => "OBS_KEY_ESCAPE",
        "Delete" => "OBS_KEY_DELETE",
        "ArrowUp" => "OBS_KEY_UP",
        "ArrowDown" => "OBS_KEY_DOWN",
        "ArrowLeft" => "OBS_KEY_LEFT",
        "ArrowRight" => "OBS_KEY_RIGHT",
        "PageUp" => "OBS_KEY_PAGEUP",
        "PageDown" => "OBS_KEY_PAGEDOWN",
        "BracketLeft" => "OBS_KEY_BRACKETLEFT",
        "BracketRight" => "OBS_KEY_BRACKETRIGHT",
        _ => "",
    };
    t.into()
}

fn translate_hotkey(h: &Value, source: &str) -> String {
    match h["actionName"].as_str().unwrap_or("") {
        "TOGGLE_SOURCE_VISIBILITY_SHOW" => format!("libobs.show_scene_item.{source}"),
        "TOGGLE_SOURCE_VISIBILITY_HIDE" => format!("libobs.hide_scene_item.{source}"),
        "SWITCH_TO_SCENE" => "OBSBasic.SelectScene".into(),
        "TOGGLE_MUTE" => "libobs.mute".into(),
        "TOGGLE_UNMUTE" => "libobs.unmute".into(),
        "PUSH_TO_MUTE" => "libobs.push-to-mute".into(),
        "PUSH_TO_TALK" => "libobs.push-to-talk".into(),
        "GAME_CAPTURE_HOTKEY_START" => "hotkey_start".into(),
        "GAME_CAPTURE_HOTKEY_STOP" => "hotkey_stop".into(),
        _ => String::new(),
    }
}

fn arr(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

fn get_hotkey_bindings(out: &mut Map<String, Value>, items: &[Value], name: &str) {
    for h in items {
        let mut list = Vec::new();
        for b in arr(&h["bindings"]) {
            let m = &b["modifiers"];
            let key = translate_key(b["key"].as_str().unwrap_or(""));
            if key == "IGNORE" {
                continue;
            }
            list.push(json!({
                "control": m["ctrl"], "shift": m["shift"],
                "command": m["meta"], "alt": m["alt"], "key": key,
            }));
        }
        out.insert(translate_hotkey(h, name), list.into());
    }
}

fn name_exists(sources: &[Value], name: &str) -> bool {
    sources.iter().any(|s| s["name"].as_str() == Some(name))
}

fn unique(sources: &[Value], name: &str) -> String {
    let mut out = name.to_string();
    let mut copy = 1;
    while name_exists(sources, &out) {
        out = format!("{name}({copy})");
        copy += 1;
    }
    out
}

fn source_name_from_id(root: &Value, sources: &[Value], id: &str) -> String {
    if let Some(s) = sources.iter().find(|s| s["sl_id"].as_str() == Some(id)) {
        return s["name"].as_str().unwrap_or("").into();
    }
    for sc in arr(&root["scenes"]["items"]) {
        if sc["id"].as_str() == Some(id) {
            return unique(sources, sc["name"].as_str().unwrap_or(""));
        }
    }
    String::new()
}

fn translate_screen_capture(s: &mut Map<String, Value>, ty: &mut String) {
    let info = s.get("capture_source_list").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let pos = info.find(':');
    let sub = &info[..pos.unwrap_or(info.len())];
    match sub {
        "game" => *ty = "game_capture".into(),
        "monitor" => {
            *ty = "monitor_capture".into();
            // sl.cpp keeps the ':' (substr(pos))
            s.insert("monitor".into(), info[pos.unwrap_or(info.len())..].into());
        }
        "window" => {
            *ty = "window_capture".into();
            let c = s.get("capture_cursor").cloned().unwrap_or(Value::Null);
            s.insert("cursor".into(), c);
            let w = s.get("capture_window_line").and_then(|v| v.as_str()).unwrap_or("").to_string();
            s.insert("window".into(), w.into());
            s.insert("capture_cursor".into(), Value::Null);
        }
        _ => {}
    }
    for k in [
        "auto_capture_rules_path",
        "auto_placeholder_image",
        "auto_placeholder_message",
        "capture_source_list",
        "capture_window_line",
    ] {
        s.insert(k.into(), Value::Null);
    }
}

fn filters(v: &Value) -> Vec<Value> {
    arr(&v["filters"]["items"])
        .into_iter()
        .map(|mut f| {
            let t = f["type"].clone();
            f["id"] = t;
            f
        })
        .collect()
}

/// attempt_import (sl.cpp): Streamlabs collection → OBS collection JSON.
pub fn slobs_to_obs(root: &Value, name: &str) -> Value {
    let mut out_sources: Vec<Value> = Vec::new();
    for s in arr(&root["sources"]["items"]) {
        let sync = (s["syncOffset"]["sec"].as_f64().unwrap_or(0.0) * 1e9
            + s["syncOffset"]["nsec"].as_f64().unwrap_or(0.0)) as i64;
        let mut hk = Map::new();
        get_hotkey_bindings(&mut hk, &arr(&s["hotkeys"]["items"]), "");
        let out_name = unique(&out_sources, s["name"].as_str().unwrap_or(""));
        let mut ty = s["type"].as_str().unwrap_or("").to_string();
        let mut settings = s["settings"].as_object().cloned().unwrap_or_default();
        if ty == "screen_capture" {
            translate_screen_capture(&mut settings, &mut ty);
        }
        out_sources.push(json!({
            "filters": filters(&s),
            "hotkeys": hk,
            "id": ty,
            "sl_id": s["id"],
            "settings": settings,
            "sync": sync,
            "volume": s["volume"].as_f64().unwrap_or(0.0),
            "muted": s["muted"].as_bool().unwrap_or(false),
            "name": out_name,
            "monitoring_type": s["monitoringType"].as_i64().unwrap_or(0),
        }));
    }
    let mut scene_name = String::new();
    for sc in arr(&root["scenes"]["items"]) {
        let mut hk = Map::new();
        get_hotkey_bindings(&mut hk, &arr(&sc["hotkeys"]["items"]), "");
        let out_name = unique(&out_sources, sc["name"].as_str().unwrap_or(""));
        if scene_name.is_empty() {
            scene_name = out_name.clone();
        }
        // get_scene_items
        let mut items = Vec::new();
        for (i, it) in arr(&sc["sceneItems"]["items"]).iter().enumerate() {
            let n = source_name_from_id(root, &out_sources, it["sourceId"].as_str().unwrap_or(""));
            get_hotkey_bindings(&mut hk, &arr(&it["hotkeys"]["items"]), &n);
            let c = &it["crop"];
            items.push(json!({
                "name": n,
                "id": i,
                "pos": {"x": it["x"], "y": it["y"]},
                "scale": {"x": it["scaleX"], "y": it["scaleY"]},
                "rot": it["rotation"],
                "visible": it["visible"],
                "crop_top": c["top"],
                "crop_bottom": c["bottom"],
                "crop_left": c["left"],
                "crop_right": c["right"],
            }));
        }
        let n = items.len();
        out_sources.push(json!({
            "filters": filters(&sc),
            "hotkeys": hk,
            "id": "scene",
            "sl_id": sc["id"],
            "settings": {"items": items, "id_counter": n},
            "volume": 1.0,
            "name": out_name,
            "private_settings": {},
        }));
    }
    let t_id = root["transitions"]["defaultTransitionId"].as_str().unwrap_or("");
    let mut transition_name = String::new();
    let mut out_transitions = Vec::new();
    for t in arr(&root["transitions"]["transitions"]) {
        let n = t["name"].as_str().unwrap_or("").to_string();
        if t["id"].as_str() == Some(t_id) {
            transition_name = n.clone();
        }
        out_transitions.push(json!({
            "id": t["type"],
            "settings": t["settings"],
            "name": n,
            "duration": t["duration"].as_i64().unwrap_or(0),
        }));
    }
    json!({
        "sources": out_sources,
        "transitions": out_transitions,
        "current_scene": scene_name,
        "current_program_scene": scene_name,
        "current_transition": transition_name,
        "name": if name.is_empty() { "Streamlabs Import" } else { name },
    })
}

/// SLImporter::Name: the collection name from `manifest.json` next to
/// the file (`collections[].id` = file name), else "Unknown Streamlabs Import".
pub fn slobs_name(path: &std::path::Path) -> String {
    let file = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let Some(m) = path
        .parent()
        .and_then(|d| std::fs::read_to_string(d.join("manifest.json")).ok())
    else {
        return "Unknown Streamlabs Import".into();
    };
    let Ok(m) = serde_json::from_str::<Value>(&m) else {
        return String::new();
    };
    arr(&m["collections"])
        .iter()
        .find(|c| c["id"].as_str() == Some(file.as_str()))
        .and_then(|c| c["name"].as_str())
        .map(String::from)
        .unwrap_or_else(|| "Unknown Streamlabs Import".into())
}

// ------------------------------------------------------------ studio.cpp

/// TranslateOSStudio, Windows branch: source types from macOS / Linux
/// collections mapped to their Windows equivalents.
pub fn translate_os_studio(res: &mut Value) {
    let Some(sources) = res.get_mut("sources").and_then(|v| v.as_array_mut()) else {
        return;
    };
    for s in sources {
        let id = s["id"].as_str().unwrap_or("").to_string();
        let direct = |s: &mut Value, after: &str| {
            s["id"] = after.into();
            s["versioned_id"] = after.into();
        };
        let clear = |s: &mut Value, after: &str| {
            s["id"] = after.into();
            s["settings"] = json!({});
            s["versioned_id"] = after.into();
        };
        match id.as_str() {
            "text_ft2_source" => direct(s, "text_gdiplus"),
            "syphon-input" => clear(s, "game_capture"),
            "coreaudio_input_capture" | "pulse_input_capture" | "alsa_input_capture" => {
                clear(s, "wasapi_input_capture")
            }
            "coreaudio_output_capture" | "pulse_output_capture" | "jack_output_capture" => {
                clear(s, "wasapi_output_capture")
            }
            "av_capture_input" | "v4l2_input" => clear(s, "dshow_input"),
            "xcomposite_input" => clear(s, "window_capture"),
            "monitor_capture" | "xshm_input" => {
                if let Some(c) = s["settings"].get("show_cursor").filter(|v| !v.is_null()).cloned() {
                    s["settings"]["capture_cursor"] = Value::Bool(c.as_bool().unwrap_or(false));
                }
                s["id"] = "monitor_capture".into();
            }
            _ => {}
        }
    }
}

/// TranslatePaths: strings starting with "./" resolved against the folder
/// the collection came from (only when they stay inside it).
pub fn translate_paths(res: &mut Value, root_dir: &std::path::Path) {
    match res {
        Value::String(s) if s.starts_with("./") => {
            let p = root_dir.join(&s[2..]);
            if let (Ok(abs), Ok(root)) = (std::path::absolute(&p), std::path::absolute(root_dir)) {
                if abs.starts_with(&root) && abs != root {
                    *s = abs.display().to_string();
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|v| translate_paths(v, root_dir)),
        Value::Object(o) => o.values_mut().for_each(|v| translate_paths(v, root_dir)),
        _ => {}
    }
}

/// Every import (OBSImporter): convert Streamlabs files, then translate
/// OS-specific source types and relative paths.
pub fn import_json(path: &std::path::Path, text: &str) -> Option<Value> {
    let mut v: Value = serde_json::from_str(text).ok()?;
    if is_slobs(&v) {
        v = slobs_to_obs(&v, &slobs_name(path));
    }
    translate_os_studio(&mut v);
    // QDir(path).filePath("..") = the folder holding the file
    let dir = path.parent().unwrap_or(std::path::Path::new("."));
    translate_paths(&mut v, dir);
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_slobs_collection() {
        let j = json!({
            "nodeType": "RootNode",
            "sources": {"items": [
                {"id": "s1", "name": "Cam", "type": "dshow_input", "settings": {}, "volume": 1.0},
                {"id": "w1", "name": "Win", "type": "screen_capture", "volume": 1.0,
                 "settings": {"capture_source_list": "window:123", "capture_window_line": "a:b:c.exe", "capture_cursor": true}},
                {"id": "t1", "name": "Title", "type": "text_gdiplus", "settings": {"text": "hi"}, "volume": 1.0,
                 "filters": {"items": [{"name": "C", "type": "color_filter", "visible": false}]},
                 "hotkeys": {"items": [{"actionName": "TOGGLE_MUTE", "bindings": [{"key": "KeyM", "modifiers": {"ctrl": true}}]}]}}
            ]},
            "scenes": {"items": [
                {"id": "sc1", "name": "Cam", "sceneItems": {"items": [
                    {"sourceId": "s1", "x": 10, "y": 20, "scaleX": 0.5, "scaleY": 0.5, "rotation": 0, "visible": true,
                     "crop": {"left": 4, "top": 0, "right": 0, "bottom": 0}},
                    {"sourceId": "t1", "x": 0, "y": 0, "scaleX": 1, "scaleY": 1, "rotation": 0, "visible": false,
                     "crop": {"left": 0, "top": 0, "right": 0, "bottom": 0}}
                ]}}
            ]},
            "transitions": {"defaultTransitionId": "tr1", "transitions": [
                {"id": "tr1", "name": "Fade", "type": "fade_transition", "duration": 300, "settings": {}}
            ]}
        });
        assert!(is_slobs(&j));
        let o = slobs_to_obs(&j, "");
        assert_eq!(o["name"], "Streamlabs Import");
        assert_eq!(o["current_transition"], "Fade");
        let srcs = o["sources"].as_array().unwrap();
        // scene renamed: a source already uses "Cam"
        assert_eq!(srcs[3]["name"], "Cam(1)");
        assert_eq!(srcs[1]["id"], "window_capture");
        assert_eq!(srcs[1]["settings"]["window"], "a:b:c.exe");
        assert_eq!(srcs[1]["settings"]["cursor"], true);
        assert_eq!(srcs[2]["hotkeys"]["libobs.mute"][0]["key"], "OBS_KEY_M");
        let c = crate::collection::SceneCollection::from_json(&o.to_string()).unwrap();
        let sc = c.scene("Cam(1)").unwrap();
        assert_eq!(sc.items.len(), 2);
        assert_eq!(sc.items[0].pos.x, 10.0);
        assert_eq!(sc.items[0].crop.left, 4);
        assert!(!sc.items[1].visible);
        // sl.cpp copies filters as-is ("visible" is not mapped to "enabled")
        assert!(c.source("Title").unwrap().filters[0].enabled);
    }

    #[test]
    fn translates_other_os_sources() {
        let mut v = json!({"sources": [
            {"id": "text_ft2_source", "settings": {"text": "x"}},
            {"id": "pulse_input_capture", "settings": {"device_id": "a"}},
            {"id": "xshm_input", "settings": {"show_cursor": false}},
            {"id": "image_source", "settings": {"file": "./img/a.png"}}
        ]});
        translate_os_studio(&mut v);
        assert_eq!(v["sources"][0]["id"], "text_gdiplus");
        assert_eq!(v["sources"][0]["settings"]["text"], "x");
        assert_eq!(v["sources"][1]["id"], "wasapi_input_capture");
        assert_eq!(v["sources"][1]["settings"], json!({}));
        assert_eq!(v["sources"][2]["id"], "monitor_capture");
        assert_eq!(v["sources"][2]["settings"]["capture_cursor"], false);
        let root = std::env::temp_dir().join("obsr_import_root");
        translate_paths(&mut v, &root);
        let f = v["sources"][3]["settings"]["file"].as_str().unwrap();
        assert!(f.ends_with("a.png") && !f.starts_with("./"), "{f}");
    }
}
