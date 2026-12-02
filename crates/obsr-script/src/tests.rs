use super::*;
use std::cell::RefCell;

#[derive(Default)]
struct Mock {
    log: RefCell<Vec<String>>,
    scene: RefCell<String>,
    text: RefCell<Map<String, Value>>,
    streaming: RefCell<bool>,
    visible: RefCell<bool>,
}

impl Host for Mock {
    fn log(&self, _l: i64, _s: &str, m: &str) {
        self.log.borrow_mut().push(m.to_string());
    }
    fn scene_names(&self) -> Vec<String> {
        vec!["A".into(), "B".into()]
    }
    fn current_scene(&self) -> String {
        self.scene.borrow().clone()
    }
    fn set_current_scene(&self, n: &str) {
        *self.scene.borrow_mut() = n.into();
    }
    fn preview_scene(&self) -> String {
        String::new()
    }
    fn set_preview_scene(&self, _: &str) {}
    fn studio_mode(&self) -> bool {
        false
    }
    fn set_studio_mode(&self, _: bool) {}
    fn sources(&self) -> Vec<(String, String)> {
        vec![("Text".into(), "text_gdiplus".into())]
    }
    fn source_id(&self, n: &str) -> Option<String> {
        match n {
            "Text" => Some("text_gdiplus".into()),
            "A" | "B" => Some("scene".into()),
            _ => None,
        }
    }
    fn source_settings(&self, _: &str) -> Value {
        Value::Object(self.text.borrow().clone())
    }
    fn update_source(&self, _: &str, s: &Map<String, Value>) {
        self.text.borrow_mut().extend(s.clone());
    }
    fn source_muted(&self, _: &str) -> bool {
        false
    }
    fn set_source_muted(&self, _: &str, _: bool) {}
    fn source_volume(&self, _: &str) -> f64 {
        1.0
    }
    fn set_source_volume(&self, _: &str, _: f64) {}
    fn scene_items(&self, s: &str) -> Vec<(i64, String, bool)> {
        if s == "A" {
            vec![(1, "Text".into(), *self.visible.borrow())]
        } else {
            vec![]
        }
    }
    fn set_item_visible(&self, _: &str, _: i64, v: bool) {
        *self.visible.borrow_mut() = v;
    }
    fn output_active(&self, o: Output) -> bool {
        o == Output::Streaming && *self.streaming.borrow()
    }
    fn output_control(&self, o: Output, start: bool) {
        if o == Output::Streaming {
            *self.streaming.borrow_mut() = start;
        }
    }
    fn recording_paused(&self) -> bool {
        false
    }
    fn set_recording_paused(&self, _: bool) {}
    fn save_replay(&self) {}
}

const SCRIPT: &str = r#"
obs = obslua
source_name = ""
count = 0
events = 0

function script_description()
    return "Counts and writes text"
end

function script_properties()
    local props = obs.obs_properties_create()
    local p = obs.obs_properties_add_list(props, "source", "Text Source", obs.OBS_COMBO_TYPE_EDITABLE, obs.OBS_COMBO_FORMAT_STRING)
    local sources = obs.obs_enum_sources()
    if sources ~= nil then
        for _, source in ipairs(sources) do
            obs.obs_property_list_add_string(p, obs.obs_source_get_name(source), obs.obs_source_get_name(source))
        end
    end
    obs.source_list_release(sources)
    obs.obs_properties_add_int(props, "duration", "Duration (minutes)", 1, 100000, 1)
    obs.obs_properties_add_button(props, "go", "Go to B", function(props, p)
        local scenes = obs.obs_frontend_get_scenes()
        obs.obs_frontend_set_current_scene(scenes[2])
        obs.source_list_release(scenes)
        return false
    end)
    return props
end

function script_defaults(settings)
    obs.obs_data_set_default_int(settings, "duration", 5)
end

function tick()
    count = count + 1
    if count == 3 then obs.timer_remove(tick) end
end

function script_update(settings)
    source_name = obs.obs_data_get_string(settings, "source")
    local src = obs.obs_get_source_by_name(source_name)
    if src ~= nil then
        local s = obs.obs_data_create()
        obs.obs_data_set_string(s, "text", "dur=" .. obs.obs_data_get_int(settings, "duration"))
        obs.obs_source_update(src, s)
        obs.obs_data_release(s)
        obs.obs_source_release(src)
    end
end

function on_event(e)
    if e == obs.OBS_FRONTEND_EVENT_STREAMING_STARTED then events = events + 1 end
end

function script_load(settings)
    obs.timer_add(tick, 1)
    obs.obs_frontend_add_event_callback(on_event)
    obs.script_log(obs.LOG_INFO, "loaded " .. script_path())
    local scene = obs.obs_scene_from_source(obs.obs_get_source_by_name("A"))
    local item = obs.obs_scene_find_source(scene, "Text")
    obs.obs_sceneitem_set_visible(item, true)
end
"#;

#[test]
fn obslua_script_runs() {
    let dir = std::env::temp_dir().join(format!("obsr-script-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("counter.lua");
    std::fs::write(&path, SCRIPT).unwrap();
    let mock = Rc::new(Mock::default());
    let mut s = Script::load(&path, Map::new(), mock.clone());
    assert_eq!(s.error, None);
    assert_eq!(s.description, "Counts and writes text");
    assert_eq!(s.props.len(), 3);
    assert!(matches!(&s.props[0].kind, PropKind::List { items, .. } if items.len() == 1));
    assert!(mock.log.borrow()[0].starts_with("loaded "));
    assert!(*mock.visible.borrow());

    // property change → script_update → source updated (default duration 5)
    s.set_setting("source", Value::from("Text"));
    assert_eq!(
        mock.text.borrow().get("text").and_then(|v| v.as_str()),
        Some("dur=5")
    );
    s.set_setting("duration", Value::from(7));
    assert_eq!(
        mock.text.borrow().get("text").and_then(|v| v.as_str()),
        Some("dur=7")
    );

    // button
    s.click(2);
    assert_eq!(*mock.scene.borrow(), "B");

    // timers stop after timer_remove
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(3));
        s.tick(0.003);
    }
    let count: i64 = s.lua.globals().get("count").unwrap();
    assert_eq!(count, 3);

    s.fire(event_id("STREAMING_STARTED").unwrap());
    let ev: i64 = s.lua.globals().get("events").unwrap();
    assert_eq!(ev, 1);

    let saved = s.save();
    assert_eq!(saved.get("duration"), Some(&Value::from(7)));
    s.unload();

    // syntax errors are reported, not fatal
    std::fs::write(&path, "function (").unwrap();
    let bad = Script::load(&path, Map::new(), mock.clone());
    assert!(bad.error.is_some());
    let _ = std::fs::remove_dir_all(dir);
}

const PY_SCRIPT: &str = r#"
import obspython as obs
count = 0

def script_description():
    return "Python counter"

def script_properties():
    props = obs.obs_properties_create()
    p = obs.obs_properties_add_list(props, "source", "Text Source", obs.OBS_COMBO_TYPE_EDITABLE, obs.OBS_COMBO_FORMAT_STRING)
    for s in obs.obs_enum_sources():
        obs.obs_property_list_add_string(p, obs.obs_source_get_name(s), obs.obs_source_get_name(s))
    obs.obs_properties_add_int(props, "duration", "Duration", 1, 100, 1)
    def go(props, prop):
        scenes = obs.obs_frontend_get_scenes()
        obs.obs_frontend_set_current_scene(scenes[1])
        return False
    obs.obs_properties_add_button(props, "go", "Go to B", go)
    return props

def script_defaults(settings):
    obs.obs_data_set_default_int(settings, "duration", 5)

def script_update(settings):
    src = obs.obs_get_source_by_name(obs.obs_data_get_string(settings, "source"))
    if src is not None:
        d = obs.obs_data_create()
        obs.obs_data_set_string(d, "text", "dur=%d" % obs.obs_data_get_int(settings, "duration"))
        obs.obs_source_update(src, d)

def script_load(settings):
    print("loaded")
    scene = obs.obs_scene_from_source(obs.obs_get_source_by_name("A"))
    obs.obs_sceneitem_set_visible(obs.obs_scene_find_source(scene, "Text"), True)
"#;

#[test]
fn python_script_runs() {
    if std::process::Command::new(crate::python::python_exe(""))
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let dir = std::env::temp_dir().join(format!("obsr-py-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("counter.py");
    std::fs::write(&path, PY_SCRIPT).unwrap();
    let mock = Rc::new(Mock::default());
    let mut s = AnyScript::load(&path, Map::new(), mock.clone(), "");
    assert_eq!(s.error(), None);
    assert_eq!(s.description(), "Python counter");
    assert_eq!(s.props().len(), 3);
    assert!(*mock.visible.borrow());
    let wait = |s: &mut AnyScript, f: &dyn Fn() -> bool| {
        for _ in 0..200 {
            s.tick(0.01);
            if f() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    };
    s.set_setting("source", Value::from("Text"));
    assert!(wait(&mut s, &|| mock
        .text
        .borrow()
        .get("text")
        .and_then(|v| v.as_str())
        == Some("dur=5")));
    s.click(2);
    assert!(wait(&mut s, &|| *mock.scene.borrow() == "B"));
    assert!(mock.log.borrow().iter().any(|l| l == "loaded"));
    assert_eq!(s.save().get("source"), Some(&Value::from("Text")));
    s.unload();
    let _ = std::fs::remove_dir_all(dir);
}
