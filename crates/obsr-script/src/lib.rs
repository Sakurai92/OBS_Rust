//! OBS-compatible Lua scripting (ツール → スクリプト).
//!
//! Each script runs in its own Lua 5.1 state (OBS uses LuaJIT, which is
//! Lua 5.1 compatible) with an `obslua` module providing the commonly used
//! part of OBS' scripting API: script_* callbacks, obs_data_*, properties,
//! sources / scenes / scene items, frontend controls, events and timers.
//! The application implements [`Host`] to connect it to the engine.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use mlua::{Function, Lua, MultiValue, Table, UserData, UserDataRef, Value as LV};
use serde_json::{json, Map, Value};

pub const LOG_ERROR: i64 = 100;
pub const LOG_WARNING: i64 = 200;
pub const LOG_INFO: i64 = 300;
pub const LOG_DEBUG: i64 = 400;

/// Outputs scripts can control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Streaming,
    Recording,
    ReplayBuffer,
    VirtualCam,
}

/// What the scripts can see and do in the application.
pub trait Host {
    fn log(&self, level: i64, script: &str, msg: &str);
    fn scene_names(&self) -> Vec<String>;
    fn current_scene(&self) -> String;
    fn set_current_scene(&self, name: &str);
    fn preview_scene(&self) -> String;
    fn set_preview_scene(&self, name: &str);
    fn studio_mode(&self) -> bool;
    fn set_studio_mode(&self, on: bool);
    /// (name, id) of every input source (not scenes).
    fn sources(&self) -> Vec<(String, String)>;
    /// id of a source or scene ("scene" for scenes).
    fn source_id(&self, name: &str) -> Option<String>;
    fn source_settings(&self, name: &str) -> Value;
    fn update_source(&self, name: &str, settings: &Map<String, Value>);
    fn source_muted(&self, name: &str) -> bool;
    fn set_source_muted(&self, name: &str, muted: bool);
    fn source_volume(&self, name: &str) -> f64;
    fn set_source_volume(&self, name: &str, vol: f64);
    /// (item id, source name, visible)
    fn scene_items(&self, scene: &str) -> Vec<(i64, String, bool)>;
    fn set_item_visible(&self, scene: &str, id: i64, visible: bool);
    fn output_active(&self, o: Output) -> bool;
    fn output_control(&self, o: Output, start: bool);
    fn recording_paused(&self) -> bool;
    fn set_recording_paused(&self, pause: bool);
    fn save_replay(&self);
    /// The rest of the obspython / obslua API (see EXT_API): `m` is the OBS
    /// function name without "obs_", args are JSON (sources by name, scene
    /// items as [scene, id, source], vec2 as [x, y]).
    fn call(&self, _m: &str, _args: &[Value]) -> Value {
        Value::Null
    }
}

/// Extended API: (OBS function, argument kinds, return kind).
/// Args: s source/scene, i scene item, n number, b bool, t string,
/// d obs_data, v vec2 in, o vec2 out. Returns: _ nothing, v value,
/// s source, S source list, i scene item, I item list.
pub const EXT_API: &[(&str, &str, &str)] = &[
    ("obs_sceneitem_get_pos", "io", "_"),
    ("obs_sceneitem_set_pos", "iv", "_"),
    ("obs_sceneitem_get_scale", "io", "_"),
    ("obs_sceneitem_set_scale", "iv", "_"),
    ("obs_sceneitem_get_bounds", "io", "_"),
    ("obs_sceneitem_set_bounds", "iv", "_"),
    ("obs_sceneitem_get_rot", "i", "v"),
    ("obs_sceneitem_set_rot", "in", "_"),
    ("obs_sceneitem_get_alignment", "i", "v"),
    ("obs_sceneitem_set_alignment", "in", "_"),
    ("obs_sceneitem_get_bounds_type", "i", "v"),
    ("obs_sceneitem_set_bounds_type", "in", "_"),
    ("obs_sceneitem_get_bounds_alignment", "i", "v"),
    ("obs_sceneitem_set_bounds_alignment", "in", "_"),
    ("obs_sceneitem_locked", "i", "v"),
    ("obs_sceneitem_set_locked", "ib", "_"),
    ("obs_sceneitem_set_order", "in", "_"),
    ("obs_sceneitem_set_order_position", "in", "_"),
    ("obs_sceneitem_get_order_position", "i", "v"),
    ("obs_sceneitem_remove", "i", "_"),
    ("obs_sceneitem_select", "ib", "_"),
    ("obs_sceneitem_selected", "i", "v"),
    ("obs_sceneitem_get_scale_filter", "i", "v"),
    ("obs_sceneitem_set_scale_filter", "in", "_"),
    ("obs_sceneitem_get_blending_mode", "i", "v"),
    ("obs_sceneitem_set_blending_mode", "in", "_"),
    ("obs_sceneitem_is_group", "i", "v"),
    ("obs_scene_add", "ss", "i"),
    ("obs_scene_create", "t", "s"),
    ("obs_scene_get_items", "s", "I"),
    ("obs_source_create", "ttd", "s"),
    ("obs_source_remove", "s", "_"),
    ("obs_source_set_name", "st", "_"),
    ("obs_source_get_width", "s", "v"),
    ("obs_source_get_height", "s", "v"),
    ("obs_source_enabled", "s", "v"),
    ("obs_source_set_enabled", "sb", "_"),
    ("obs_source_active", "s", "v"),
    ("obs_source_showing", "s", "v"),
    ("obs_source_get_sync_offset", "s", "v"),
    ("obs_source_set_sync_offset", "sn", "_"),
    ("obs_source_get_audio_mixers", "s", "v"),
    ("obs_source_set_audio_mixers", "sn", "_"),
    ("obs_source_get_monitoring_type", "s", "v"),
    ("obs_source_set_monitoring_type", "sn", "_"),
    ("obs_source_get_balance_value", "s", "v"),
    ("obs_source_set_balance_value", "sn", "_"),
    ("obs_source_get_filter_by_name", "st", "s"),
    ("obs_source_filter_count", "s", "v"),
    ("obs_source_media_play_pause", "sb", "_"),
    ("obs_source_media_restart", "s", "_"),
    ("obs_source_media_stop", "s", "_"),
    ("obs_source_media_next", "s", "_"),
    ("obs_source_media_previous", "s", "_"),
    ("obs_source_media_get_duration", "s", "v"),
    ("obs_source_media_get_time", "s", "v"),
    ("obs_source_media_set_time", "sn", "_"),
    ("obs_source_media_get_state", "s", "v"),
    ("obs_frontend_get_transitions", "", "S"),
    ("obs_frontend_get_current_transition", "", "s"),
    ("obs_frontend_set_current_transition", "s", "_"),
    ("obs_frontend_get_transition_duration", "", "v"),
    ("obs_frontend_set_transition_duration", "n", "_"),
    ("obs_frontend_get_scene_collections", "", "v"),
    ("obs_frontend_get_current_scene_collection", "", "v"),
    ("obs_frontend_set_current_scene_collection", "t", "_"),
    ("obs_frontend_get_profiles", "", "v"),
    ("obs_frontend_get_current_profile", "", "v"),
    ("obs_frontend_set_current_profile", "t", "_"),
    ("obs_frontend_take_screenshot", "", "_"),
    ("obs_frontend_take_source_screenshot", "s", "_"),
    ("obs_frontend_get_current_record_output_path", "", "v"),
    ("obs_frontend_get_last_recording", "", "v"),
    ("obs_frontend_get_last_replay", "", "v"),
    ("obs_frontend_get_last_screenshot", "", "v"),
    ("obs_frontend_recording_split_file", "", "v"),
    ("obs_frontend_recording_add_chapter", "t", "v"),
    ("obs_frontend_save", "", "_"),
    ("obs_frontend_reset_video", "", "_"),
    ("obs_frontend_open_projector", "tntt", "_"),
    ("obs_get_version_string", "", "v"),
    ("obs_get_frame_interval_ns", "", "v"),
    ("obs_get_active_fps", "", "v"),
    ("obs_get_average_frame_time_ns", "", "v"),
    ("obs_get_total_frames", "", "v"),
    ("obs_get_lagged_frames", "", "v"),
];

// ------------------------------------------------------------------ data

#[derive(Default, Debug)]
pub struct DataInner {
    pub values: Map<String, Value>,
    pub defaults: Map<String, Value>,
}

/// obs_data_t
#[derive(Clone, Default, Debug)]
pub struct Data(pub Rc<RefCell<DataInner>>);

impl Data {
    pub fn from_map(m: Map<String, Value>) -> Self {
        Data(Rc::new(RefCell::new(DataInner {
            values: m,
            defaults: Map::new(),
        })))
    }
    pub fn get(&self, k: &str) -> Option<Value> {
        let d = self.0.borrow();
        d.values.get(k).or_else(|| d.defaults.get(k)).cloned()
    }
    pub fn set(&self, k: &str, v: Value) {
        self.0.borrow_mut().values.insert(k.to_string(), v);
    }
    pub fn values(&self) -> Map<String, Value> {
        self.0.borrow().values.clone()
    }
    /// values with defaults filled in (what a property UI shows)
    pub fn merged(&self) -> Map<String, Value> {
        let d = self.0.borrow();
        let mut m = d.defaults.clone();
        for (k, v) in &d.values {
            m.insert(k.clone(), v.clone());
        }
        m
    }
}
impl UserData for Data {}

#[derive(Clone, Default)]
struct DataArray(Rc<RefCell<Vec<Value>>>);
impl UserData for DataArray {}

#[derive(Clone)]
struct Source(String);
impl UserData for Source {}

#[derive(Clone)]
struct Scene(String);
impl UserData for Scene {}

#[derive(Clone)]
struct SceneItem {
    scene: String,
    id: i64,
    source: String,
}
impl UserData for SceneItem {}

// ------------------------------------------------------------ properties

#[derive(Clone, Debug, PartialEq)]
pub enum PropKind {
    Bool,
    Int {
        min: f64,
        max: f64,
        step: f64,
        slider: bool,
    },
    Float {
        min: f64,
        max: f64,
        step: f64,
        slider: bool,
    },
    /// OBS_TEXT_DEFAULT / PASSWORD / MULTILINE / INFO
    Text(i64),
    /// OBS_PATH_FILE / FILE_SAVE / DIRECTORY
    Path {
        ptype: i64,
        filter: String,
        default: String,
    },
    /// combo type, format, items (label, value)
    List {
        ctype: i64,
        format: i64,
        items: Vec<(String, Value)>,
    },
    Color,
    Font,
    Button,
    EditableList,
    Group,
}

#[derive(Clone)]
pub struct Prop {
    pub name: String,
    pub desc: String,
    pub long_desc: String,
    pub kind: PropKind,
    pub visible: bool,
    pub enabled: bool,
    callback: Option<Function>,
    modified: Option<Function>,
}

#[derive(Clone, Default)]
struct Props(Rc<RefCell<Vec<Prop>>>);
impl UserData for Props {}

#[derive(Clone)]
struct PropRef(Props, usize);
impl UserData for PropRef {}

// ---------------------------------------------------------------- state

struct Timer {
    f: Function,
    interval: f64,
    next: f64,
    removed: bool,
}

struct State {
    host: Rc<dyn Host>,
    name: String,
    path: PathBuf,
    timers: RefCell<Vec<Timer>>,
    events: RefCell<Vec<Function>>,
    /// obs_hotkey_register_frontend callbacks (name, callback)
    hotkeys: RefCell<Vec<(String, Function)>>,
    start: Instant,
}

impl State {
    fn now_ms(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }
}

fn host(lua: &Lua) -> Rc<dyn Host> {
    lua.app_data_ref::<State>().expect("state").host.clone()
}

/// One loaded script file.
pub struct Script {
    pub path: PathBuf,
    pub name: String,
    lua: Lua,
    pub settings: Data,
    pub description: String,
    pub props: Vec<Prop>,
    pub error: Option<String>,
}

fn json_to_lua(lua: &Lua, v: &Value) -> mlua::Result<LV> {
    Ok(match v {
        Value::Null => LV::Nil,
        Value::Bool(b) => LV::Boolean(*b),
        Value::Number(n) => LV::Number(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => LV::String(lua.create_string(s)?),
        Value::Array(a) => {
            LV::UserData(lua.create_userdata(DataArray(Rc::new(RefCell::new(a.clone()))))?)
        }
        Value::Object(o) => LV::UserData(lua.create_userdata(Data::from_map(o.clone()))?),
    })
}

fn num(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9e15 {
        Value::from(n as i64)
    } else {
        serde_json::Number::from_f64(n)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

fn lua_to_json(v: &LV) -> Value {
    match v {
        LV::Nil => Value::Null,
        LV::Boolean(b) => Value::Bool(*b),
        LV::Integer(i) => Value::from(*i),
        LV::Number(n) => num(*n),
        LV::String(s) => Value::String(s.to_string_lossy()),
        LV::UserData(u) => {
            if let Ok(d) = u.borrow::<Data>() {
                Value::Object(d.values())
            } else if let Ok(a) = u.borrow::<DataArray>() {
                Value::Array(a.0.borrow().clone())
            } else {
                Value::Null
            }
        }
        _ => Value::Null,
    }
}

fn install(lua: &Lua) -> mlua::Result<()> {
    let m = lua.create_table()?;
    let g = lua.globals();

    macro_rules! f {
        ($name:expr, $body:expr) => {
            m.set($name, lua.create_function($body)?)?;
        };
    }

    // ---- constants
    for (k, v) in [
        ("LOG_ERROR", LOG_ERROR),
        ("LOG_WARNING", LOG_WARNING),
        ("LOG_INFO", LOG_INFO),
        ("LOG_DEBUG", LOG_DEBUG),
        ("OBS_TEXT_DEFAULT", 0),
        ("OBS_TEXT_PASSWORD", 1),
        ("OBS_TEXT_MULTILINE", 2),
        ("OBS_TEXT_INFO", 3),
        ("OBS_COMBO_TYPE_INVALID", 0),
        ("OBS_COMBO_TYPE_EDITABLE", 1),
        ("OBS_COMBO_TYPE_LIST", 2),
        ("OBS_COMBO_TYPE_RADIO", 3),
        ("OBS_COMBO_FORMAT_INVALID", 0),
        ("OBS_COMBO_FORMAT_INT", 1),
        ("OBS_COMBO_FORMAT_FLOAT", 2),
        ("OBS_COMBO_FORMAT_STRING", 3),
        ("OBS_COMBO_FORMAT_BOOL", 4),
        ("OBS_PATH_FILE", 0),
        ("OBS_PATH_FILE_SAVE", 1),
        ("OBS_PATH_DIRECTORY", 2),
        ("OBS_EDITABLE_LIST_TYPE_STRINGS", 0),
        ("OBS_EDITABLE_LIST_TYPE_FILES", 1),
        ("OBS_EDITABLE_LIST_TYPE_FILES_AND_URLS", 2),
        ("OBS_GROUP_NORMAL", 1),
        ("OBS_GROUP_CHECKABLE", 2),
        ("OBS_PROPERTY_BOOL", 1),
        ("OBS_PROPERTY_INT", 2),
        ("OBS_PROPERTY_FLOAT", 3),
        ("OBS_PROPERTY_TEXT", 4),
        ("OBS_PROPERTY_PATH", 5),
        ("OBS_PROPERTY_LIST", 6),
        ("OBS_PROPERTY_COLOR", 7),
        ("OBS_PROPERTY_BUTTON", 8),
    ] {
        m.set(k, v)?;
    }
    for (i, e) in EVENTS.iter().enumerate() {
        m.set(*e, i as i64)?;
    }

    // ---- logging / misc
    let blog = lua.create_function(|lua, (level, msg): (i64, String)| {
        let s = lua.app_data_ref::<State>().unwrap();
        s.host.log(level, &s.name, &msg);
        Ok(())
    })?;
    m.set("blog", blog.clone())?;
    m.set("script_log", blog.clone())?;
    g.set("script_log", blog)?;
    let sp = lua.create_function(|lua, ()| {
        let s = lua.app_data_ref::<State>().unwrap();
        let mut p = s
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
            .to_string_lossy()
            .replace('\\', "/");
        p.push('/');
        Ok(p)
    })?;
    g.set("script_path", sp.clone())?;
    m.set("script_path", sp)?;
    f!("os_gettime_ns", |lua, ()| {
        let s = lua.app_data_ref::<State>().unwrap();
        Ok(s.start.elapsed().as_nanos() as f64)
    });

    // ---- timers / events
    // ---- hotkeys (bindings live in the app's hotkey settings, like OBS'
    // frontend hotkeys; obs_hotkey_save/load keep scripts working unchanged)
    m.set("OBS_INVALID_HOTKEY_ID", -1i64)?;
    f!("obs_hotkey_register_frontend", |lua,
                                        (name, desc, func): (
        String,
        String,
        Function
    )| {
        let s = lua.app_data_ref::<State>().unwrap();
        s.hotkeys.borrow_mut().retain(|h| h.0 != name);
        s.hotkeys.borrow_mut().push((name.clone(), func));
        Ok(s
            .host
            .call("hotkey_register", &[name.into(), desc.into()])
            .as_i64()
            .unwrap_or(0))
    });
    f!("obs_hotkey_unregister", |_, _id: LV| Ok(()));
    f!("obs_hotkey_save", |_, _id: LV| Ok(DataArray::default()));
    f!("obs_hotkey_load", |_, _a: mlua::MultiValue| Ok(()));
    f!("obs_hotkey_get_id", |_, _a: LV| Ok(0i64));
    f!("timer_add", |lua, (func, ms): (Function, f64)| {
        let s = lua.app_data_ref::<State>().unwrap();
        let now = s.now_ms();
        s.timers.borrow_mut().push(Timer {
            f: func,
            interval: ms.max(1.0),
            next: now + ms.max(1.0),
            removed: false,
        });
        Ok(())
    });
    f!("timer_remove", |lua, func: Function| {
        let s = lua.app_data_ref::<State>().unwrap();
        for t in s.timers.borrow_mut().iter_mut() {
            if t.f.to_pointer() == func.to_pointer() {
                t.removed = true;
            }
        }
        Ok(())
    });
    f!("obs_frontend_add_event_callback", |lua, func: Function| {
        lua.app_data_ref::<State>()
            .unwrap()
            .events
            .borrow_mut()
            .push(func);
        Ok(())
    });
    f!(
        "obs_frontend_remove_event_callback",
        |lua, func: Function| {
            lua.app_data_ref::<State>()
                .unwrap()
                .events
                .borrow_mut()
                .retain(|f| f.to_pointer() != func.to_pointer());
            Ok(())
        }
    );

    // ---- release functions (reference counting is automatic here)
    for n in [
        "obs_source_release",
        "obs_data_release",
        "obs_data_array_release",
        "source_list_release",
        "sceneitem_list_release",
        "obs_sceneitem_release",
        "obs_scene_release",
        "obs_properties_destroy",
        "obs_weak_source_release",
        "obs_source_addref",
        "obs_sceneitem_addref",
    ] {
        m.set(n, lua.create_function(|_, _: MultiValue| Ok(()))?)?;
    }

    // ---- obs_data
    f!("obs_data_create", |_, ()| Ok(Data::default()));
    f!("obs_data_create_from_json", |_, s: String| {
        Ok(match serde_json::from_str::<Value>(&s) {
            Ok(Value::Object(m)) => Some(Data::from_map(m)),
            _ => None,
        })
    });
    f!("obs_data_create_from_json_file", |_, p: String| {
        Ok(std::fs::read_to_string(p)
            .ok()
            .and_then(|s| match serde_json::from_str::<Value>(&s) {
                Ok(Value::Object(m)) => Some(Data::from_map(m)),
                _ => None,
            }))
    });
    f!("obs_data_save_json", |_,
                              (d, p): (
        UserDataRef<Data>,
        String
    )| {
        Ok(std::fs::write(
            p,
            serde_json::to_string_pretty(&Value::Object(d.values())).unwrap_or_default(),
        )
        .is_ok())
    });
    f!("obs_data_get_json", |_, d: UserDataRef<Data>| Ok(
        Value::Object(d.values()).to_string()
    ));
    f!("obs_data_get_string", |_,
                               (d, k): (
        UserDataRef<Data>,
        String
    )| {
        Ok(d.get(&k)
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default())
    });
    f!(
        "obs_data_get_int",
        |_, (d, k): (UserDataRef<Data>, String)| {
            Ok(d.get(&k).and_then(|v| v.as_f64()).unwrap_or(0.0).trunc())
        }
    );
    f!("obs_data_get_double", |_,
                               (d, k): (
        UserDataRef<Data>,
        String
    )| {
        Ok(d.get(&k).and_then(|v| v.as_f64()).unwrap_or(0.0))
    });
    f!("obs_data_get_bool", |_,
                             (d, k): (
        UserDataRef<Data>,
        String
    )| {
        Ok(d.get(&k).and_then(|v| v.as_bool()).unwrap_or(false))
    });
    f!(
        "obs_data_get_obj",
        |_, (d, k): (UserDataRef<Data>, String)| {
            Ok(match d.get(&k) {
                Some(Value::Object(m)) => Some(Data::from_map(m)),
                _ => None,
            })
        }
    );
    f!("obs_data_get_array", |_,
                              (d, k): (
        UserDataRef<Data>,
        String
    )| {
        Ok(match d.get(&k) {
            Some(Value::Array(a)) => Some(DataArray(Rc::new(RefCell::new(a)))),
            _ => None,
        })
    });
    f!("obs_data_has_user_value", |_,
                                   (d, k): (
        UserDataRef<Data>,
        String
    )| Ok(d
        .0
        .borrow()
        .values
        .contains_key(&k)));
    f!(
        "obs_data_erase",
        |_, (d, k): (UserDataRef<Data>, String)| {
            d.0.borrow_mut().values.remove(&k);
            Ok(())
        }
    );
    f!("obs_data_clear", |_, d: UserDataRef<Data>| {
        d.0.borrow_mut().values.clear();
        Ok(())
    });
    for (set, def) in [
        ("obs_data_set_string", "obs_data_set_default_string"),
        ("obs_data_set_int", "obs_data_set_default_int"),
        ("obs_data_set_double", "obs_data_set_default_double"),
        ("obs_data_set_bool", "obs_data_set_default_bool"),
        ("obs_data_set_obj", "obs_data_set_default_obj"),
        ("obs_data_set_array", "obs_data_set_default_array"),
    ] {
        let int = set.ends_with("_int");
        m.set(
            set,
            lua.create_function(move |_, (d, k, v): (UserDataRef<Data>, String, LV)| {
                let mut j = lua_to_json(&v);
                if int {
                    j = j
                        .as_f64()
                        .map(|n| Value::from(n.trunc() as i64))
                        .unwrap_or(j);
                }
                d.set(&k, j);
                Ok(())
            })?,
        )?;
        m.set(
            def,
            lua.create_function(move |_, (d, k, v): (UserDataRef<Data>, String, LV)| {
                let mut j = lua_to_json(&v);
                if int {
                    j = j
                        .as_f64()
                        .map(|n| Value::from(n.trunc() as i64))
                        .unwrap_or(j);
                }
                d.0.borrow_mut().defaults.insert(k, j);
                Ok(())
            })?,
        )?;
    }
    f!("obs_data_array_create", |_, ()| Ok(DataArray::default()));
    f!("obs_data_array_count", |_, a: UserDataRef<DataArray>| Ok(a
        .0
        .borrow()
        .len()));
    f!("obs_data_array_item", |lua,
                               (a, i): (
        UserDataRef<DataArray>,
        usize
    )| {
        let v = a.0.borrow().get(i).cloned().unwrap_or(Value::Null);
        json_to_lua(lua, &v)
    });
    f!("obs_data_array_push_back", |_,
                                    (a, d): (
        UserDataRef<DataArray>,
        UserDataRef<Data>
    )| {
        let mut v = a.0.borrow_mut();
        v.push(Value::Object(d.values()));
        Ok(v.len() - 1)
    });
    f!("obs_data_array_erase", |_,
                                (a, i): (
        UserDataRef<DataArray>,
        usize
    )| {
        let mut v = a.0.borrow_mut();
        if i < v.len() {
            v.remove(i);
        }
        Ok(())
    });

    // ---- sources
    f!("obs_get_source_by_name", |lua, name: String| {
        Ok(host(lua).source_id(&name).map(|_| Source(name)))
    });
    f!(
        "obs_source_get_name",
        |_, s: Option<UserDataRef<Source>>| Ok(s.map(|s| {
            // filter handles are "<source>\u{1f}<filter>"
            s.0.rsplit('\u{1f}').next().unwrap_or(&s.0).to_string()
        }))
    );
    let get_id =
        lua.create_function(|lua, s: UserDataRef<Source>| Ok(host(lua).source_id(&s.0)))?;
    m.set("obs_source_get_id", get_id.clone())?;
    m.set("obs_source_get_unversioned_id", get_id)?;
    f!("obs_source_get_settings", |lua, s: UserDataRef<Source>| {
        Ok(match host(lua).source_settings(&s.0) {
            Value::Object(m) => Data::from_map(m),
            _ => Data::default(),
        })
    });
    f!("obs_source_update", |lua,
                             (s, d): (
        UserDataRef<Source>,
        UserDataRef<Data>
    )| {
        host(lua).update_source(&s.0, &d.values());
        Ok(())
    });
    f!("obs_source_muted", |lua, s: UserDataRef<Source>| Ok(host(
        lua
    )
    .source_muted(&s.0)));
    f!("obs_source_set_muted", |lua,
                                (s, b): (
        UserDataRef<Source>,
        bool
    )| {
        host(lua).set_source_muted(&s.0, b);
        Ok(())
    });
    f!("obs_source_get_volume", |lua, s: UserDataRef<Source>| Ok(
        host(lua).source_volume(&s.0)
    ));
    f!("obs_source_set_volume", |lua,
                                 (s, v): (
        UserDataRef<Source>,
        f64
    )| {
        host(lua).set_source_volume(&s.0, v);
        Ok(())
    });
    f!("obs_enum_sources", |lua, ()| {
        let t = lua.create_table()?;
        for (i, (n, _)) in host(lua).sources().into_iter().enumerate() {
            t.set(i + 1, Source(n))?;
        }
        Ok(t)
    });

    // ---- scenes / scene items
    f!("obs_scene_from_source", |lua, s: UserDataRef<Source>| {
        Ok((host(lua).source_id(&s.0).as_deref() == Some("scene")).then(|| Scene(s.0.clone())))
    });
    f!("obs_scene_get_source", |_, s: UserDataRef<Scene>| Ok(
        Source(s.0.clone())
    ));
    f!("obs_scene_find_source", |lua,
                                 (s, name): (
        UserDataRef<Scene>,
        String
    )| {
        Ok(host(lua)
            .scene_items(&s.0)
            .into_iter()
            .find(|i| i.1 == name)
            .map(|(id, source, _)| SceneItem {
                scene: s.0.clone(),
                id,
                source,
            }))
    });
    f!("obs_scene_find_sceneitem_by_id", |lua,
                                          (s, id): (
        UserDataRef<Scene>,
        i64
    )| {
        Ok(host(lua)
            .scene_items(&s.0)
            .into_iter()
            .find(|i| i.0 == id)
            .map(|(id, source, _)| SceneItem {
                scene: s.0.clone(),
                id,
                source,
            }))
    });
    f!("obs_scene_enum_items", |lua, s: UserDataRef<Scene>| {
        let t = lua.create_table()?;
        for (i, (id, source, _)) in host(lua).scene_items(&s.0).into_iter().enumerate() {
            t.set(
                i + 1,
                SceneItem {
                    scene: s.0.clone(),
                    id,
                    source,
                },
            )?;
        }
        Ok(t)
    });
    f!(
        "obs_sceneitem_get_source",
        |_, i: UserDataRef<SceneItem>| Ok(Source(i.source.clone()))
    );
    f!("obs_sceneitem_get_id", |_, i: UserDataRef<SceneItem>| Ok(
        i.id
    ));
    f!(
        "obs_sceneitem_get_scene",
        |_, i: UserDataRef<SceneItem>| Ok(Scene(i.scene.clone()))
    );
    f!("obs_sceneitem_visible", |lua, i: UserDataRef<SceneItem>| {
        Ok(host(lua)
            .scene_items(&i.scene)
            .iter()
            .any(|x| x.0 == i.id && x.2))
    });
    f!("obs_sceneitem_set_visible", |lua,
                                     (i, v): (
        UserDataRef<SceneItem>,
        bool
    )| {
        host(lua).set_item_visible(&i.scene, i.id, v);
        Ok(())
    });

    // ---- frontend
    let scenes = |lua: &Lua| -> mlua::Result<Table> {
        let t = lua.create_table()?;
        for (i, n) in host(lua).scene_names().into_iter().enumerate() {
            t.set(i + 1, Source(n))?;
        }
        Ok(t)
    };
    f!("obs_frontend_get_scenes", move |lua, ()| scenes(lua));
    f!("obs_frontend_get_scene_names", |lua, ()| {
        let t = lua.create_table()?;
        for (i, n) in host(lua).scene_names().into_iter().enumerate() {
            t.set(i + 1, n)?;
        }
        Ok(t)
    });
    f!("obs_frontend_get_current_scene", |lua, ()| Ok(Source(
        host(lua).current_scene()
    )));
    f!("obs_frontend_set_current_scene", |lua,
                                          s: UserDataRef<
        Source,
    >| {
        host(lua).set_current_scene(&s.0);
        Ok(())
    });
    f!("obs_frontend_get_current_preview_scene", |lua, ()| {
        let h = host(lua);
        Ok(h.studio_mode().then(|| Source(h.preview_scene())))
    });
    f!(
        "obs_frontend_set_current_preview_scene",
        |lua, s: UserDataRef<Source>| {
            host(lua).set_preview_scene(&s.0);
            Ok(())
        }
    );
    f!("obs_frontend_preview_program_mode_active", |lua, ()| Ok(
        host(lua).studio_mode()
    ));
    f!("obs_frontend_set_preview_program_mode", |lua, b: bool| {
        host(lua).set_studio_mode(b);
        Ok(())
    });
    for (name, o) in [
        ("streaming", Output::Streaming),
        ("recording", Output::Recording),
        ("replay_buffer", Output::ReplayBuffer),
        ("virtualcam", Output::VirtualCam),
    ] {
        m.set(
            format!("obs_frontend_{name}_start"),
            lua.create_function(move |lua, ()| {
                host(lua).output_control(o, true);
                Ok(())
            })?,
        )?;
        m.set(
            format!("obs_frontend_{name}_stop"),
            lua.create_function(move |lua, ()| {
                host(lua).output_control(o, false);
                Ok(())
            })?,
        )?;
        m.set(
            format!("obs_frontend_{name}_active"),
            lua.create_function(move |lua, ()| Ok(host(lua).output_active(o)))?,
        )?;
    }
    f!("obs_frontend_replay_buffer_save", |lua, ()| {
        host(lua).save_replay();
        Ok(())
    });
    f!("obs_frontend_recording_pause", |lua, b: bool| {
        host(lua).set_recording_paused(b);
        Ok(())
    });
    f!("obs_frontend_recording_paused", |lua, ()| Ok(
        host(lua).recording_paused()
    ));

    // ---- extended API (EXT_API through Host::call)
    for &(fname, kinds, ret) in EXT_API {
        let key = fname.trim_start_matches("obs_");
        m.set(
            fname,
            lua.create_function(move |lua, args: mlua::MultiValue| {
                let args: Vec<LV> = args.into_iter().collect();
                let mut ja = Vec::new();
                let mut out_tbl: Option<Table> = None;
                for (i, k) in kinds.chars().enumerate() {
                    let a = args.get(i).cloned().unwrap_or(LV::Nil);
                    ja.push(match k {
                        's' => match &a {
                            LV::UserData(u) => u
                                .borrow::<Source>()
                                .map(|s| s.0.clone())
                                .or_else(|_| u.borrow::<Scene>().map(|s| s.0.clone()))
                                .map(Value::from)
                                .unwrap_or(Value::Null),
                            _ => Value::Null,
                        },
                        'i' => match &a {
                            LV::UserData(u) => u
                                .borrow::<SceneItem>()
                                .map(|x| json!([x.scene, x.id, x.source]))
                                .unwrap_or(Value::Null),
                            _ => Value::Null,
                        },
                        'd' => match &a {
                            LV::UserData(u) => u
                                .borrow::<Data>()
                                .map(|d| Value::Object(d.0.borrow().values.clone()))
                                .unwrap_or(Value::Null),
                            _ => Value::Null,
                        },
                        'v' => match &a {
                            LV::Table(t) => json!([
                                t.get::<f64>("x").unwrap_or(0.0),
                                t.get::<f64>("y").unwrap_or(0.0)
                            ]),
                            _ => Value::Null,
                        },
                        'o' => {
                            if let LV::Table(t) = &a {
                                out_tbl = Some(t.clone());
                            }
                            Value::Null
                        }
                        _ => lua_to_json(&a),
                    });
                }
                let r = host(lua).call(key, &ja);
                if let (Some(t), Some(v)) = (out_tbl, r.as_array()) {
                    t.set("x", v.first().and_then(|x| x.as_f64()).unwrap_or(0.0))?;
                    t.set("y", v.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0))?;
                    return Ok(LV::Nil);
                }
                let item = |lua: &Lua, v: &Value| -> mlua::Result<LV> {
                    match v.as_array() {
                        Some(a) if a.len() >= 3 => Ok(LV::UserData(lua.create_userdata(SceneItem {
                            scene: a[0].as_str().unwrap_or("").into(),
                            id: a[1].as_i64().unwrap_or(0),
                            source: a[2].as_str().unwrap_or("").into(),
                        })?)),
                        _ => Ok(LV::Nil),
                    }
                };
                match ret {
                    "s" => match r.as_str() {
                        Some(n) => Ok(LV::UserData(lua.create_userdata(Source(n.into()))?)),
                        None => Ok(LV::Nil),
                    },
                    "S" | "I" => {
                        let t = lua.create_table()?;
                        for (i, v) in r.as_array().cloned().unwrap_or_default().iter().enumerate() {
                            let x = if ret == "S" {
                                LV::UserData(lua.create_userdata(Source(
                                    v.as_str().unwrap_or("").into(),
                                ))?)
                            } else {
                                item(lua, v)?
                            };
                            t.set(i + 1, x)?;
                        }
                        Ok(LV::Table(t))
                    }
                    "i" => item(lua, &r),
                    "v" => json_to_lua(lua, &r),
                    _ => Ok(LV::Nil),
                }
            })?,
        )?;
    }
    f!("vec2", |lua, ()| {
        let t = lua.create_table()?;
        t.set("x", 0.0)?;
        t.set("y", 0.0)?;
        Ok(t)
    });

    // ---- properties
    f!("obs_properties_create", |_, ()| Ok(Props::default()));
    let add = |p: &Props, name: String, desc: String, kind: PropKind| -> PropRef {
        let mut v = p.0.borrow_mut();
        v.push(Prop {
            name,
            desc,
            long_desc: String::new(),
            kind,
            visible: true,
            enabled: true,
            callback: None,
            modified: None,
        });
        PropRef(p.clone(), v.len() - 1)
    };
    f!("obs_properties_add_bool", move |_,
                                        (p, n, d): (
        UserDataRef<Props>,
        String,
        String
    )| Ok(add(
        &p,
        n,
        d,
        PropKind::Bool
    )));
    for (fname, float, slider) in [
        ("obs_properties_add_int", false, false),
        ("obs_properties_add_int_slider", false, true),
        ("obs_properties_add_float", true, false),
        ("obs_properties_add_float_slider", true, true),
    ] {
        m.set(
            fname,
            lua.create_function(
                move |_,
                      (p, n, d, min, max, step): (
                    UserDataRef<Props>,
                    String,
                    String,
                    f64,
                    f64,
                    f64,
                )| {
                    let k = if float {
                        PropKind::Float {
                            min,
                            max,
                            step,
                            slider,
                        }
                    } else {
                        PropKind::Int {
                            min,
                            max,
                            step,
                            slider,
                        }
                    };
                    Ok(add(&p, n, d, k))
                },
            )?,
        )?;
    }
    f!("obs_properties_add_text", move |_,
                                        (p, n, d, t): (
        UserDataRef<Props>,
        String,
        String,
        i64
    )| Ok(add(
        &p,
        n,
        d,
        PropKind::Text(t)
    )));
    f!("obs_properties_add_path", move |_,
                                        (
        p,
        n,
        d,
        t,
        filter,
        def,
    ): (
        UserDataRef<Props>,
        String,
        String,
        i64,
        Option<String>,
        Option<String>
    )| {
        Ok(add(
            &p,
            n,
            d,
            PropKind::Path {
                ptype: t,
                filter: filter.unwrap_or_default(),
                default: def.unwrap_or_default(),
            },
        ))
    });
    f!("obs_properties_add_list", move |_,
                                        (p, n, d, ct, fmt): (
        UserDataRef<Props>,
        String,
        String,
        i64,
        i64
    )| {
        Ok(add(
            &p,
            n,
            d,
            PropKind::List {
                ctype: ct,
                format: fmt,
                items: Vec::new(),
            },
        ))
    });
    f!("obs_properties_add_color", move |_,
                                         (p, n, d): (
        UserDataRef<Props>,
        String,
        String
    )| Ok(add(
        &p,
        n,
        d,
        PropKind::Color
    )));
    f!("obs_properties_add_color_alpha", move |_,
                                               (p, n, d): (
        UserDataRef<Props>,
        String,
        String
    )| Ok(add(
        &p,
        n,
        d,
        PropKind::Color
    )));
    f!("obs_properties_add_font", move |_,
                                        (p, n, d): (
        UserDataRef<Props>,
        String,
        String
    )| Ok(add(
        &p,
        n,
        d,
        PropKind::Font
    )));
    f!("obs_properties_add_editable_list", move |_,
                                                 (
        p,
        n,
        d,
        _t,
        _f,
        _def,
    ): (
        UserDataRef<Props>,
        String,
        String,
        i64,
        Option<String>,
        Option<String>
    )| {
        Ok(add(&p, n, d, PropKind::EditableList))
    });
    f!("obs_properties_add_group", move |_,
                                         (p, n, d, _t, _g): (
        UserDataRef<Props>,
        String,
        String,
        i64,
        LV
    )| Ok(add(
        &p,
        n,
        d,
        PropKind::Group
    )));
    f!("obs_properties_add_button", move |_,
                                          (p, n, d, cb): (
        UserDataRef<Props>,
        String,
        String,
        Option<Function>
    )| {
        let r = add(&p, n, d, PropKind::Button);
        r.0 .0.borrow_mut()[r.1].callback = cb;
        Ok(r)
    });
    f!("obs_properties_get", |_,
                              (p, n): (
        UserDataRef<Props>,
        String
    )| {
        let i = p.0.borrow().iter().position(|x| x.name == n);
        Ok(i.map(|i| PropRef(p.clone(), i)))
    });
    let list_add = |r: &PropRef, label: String, v: Value| {
        if let PropKind::List { items, .. } = &mut r.0 .0.borrow_mut()[r.1].kind {
            items.push((label, v));
        }
    };
    for n in [
        "obs_property_list_add_string",
        "obs_property_list_add_int",
        "obs_property_list_add_float",
        "obs_property_list_add_bool",
    ] {
        m.set(
            n,
            lua.create_function(move |_, (r, l, v): (UserDataRef<PropRef>, String, LV)| {
                list_add(&r, l, lua_to_json(&v));
                Ok(())
            })?,
        )?;
    }
    f!("obs_property_list_clear", |_, r: UserDataRef<PropRef>| {
        if let PropKind::List { items, .. } = &mut r.0 .0.borrow_mut()[r.1].kind {
            items.clear();
        }
        Ok(())
    });
    f!("obs_property_set_visible", |_,
                                    (r, b): (
        UserDataRef<PropRef>,
        bool
    )| {
        r.0 .0.borrow_mut()[r.1].visible = b;
        Ok(())
    });
    f!("obs_property_set_enabled", |_,
                                    (r, b): (
        UserDataRef<PropRef>,
        bool
    )| {
        r.0 .0.borrow_mut()[r.1].enabled = b;
        Ok(())
    });
    f!("obs_property_set_description", |_,
                                        (r, s): (
        UserDataRef<PropRef>,
        String
    )| {
        r.0 .0.borrow_mut()[r.1].desc = s;
        Ok(())
    });
    f!("obs_property_set_long_description", |_,
                                             (r, s): (
        UserDataRef<PropRef>,
        String
    )| {
        r.0 .0.borrow_mut()[r.1].long_desc = s;
        Ok(())
    });
    f!("obs_property_set_modified_callback", |_,
                                              (r, f): (
        UserDataRef<PropRef>,
        Function
    )| {
        r.0 .0.borrow_mut()[r.1].modified = Some(f);
        Ok(())
    });
    f!("obs_property_name", |_, r: UserDataRef<PropRef>| Ok(r
        .0
         .0
        .borrow()[r.1]
        .name
        .clone()));

    // OBS scripts use `obs = obslua`; Lua 5.1 also gets `package.loaded`.
    g.set("obslua", m.clone())?;
    let loaded: Table = lua.globals().get::<Table>("package")?.get("loaded")?;
    loaded.set("obslua", m)?;
    Ok(())
}

/// OBS_FRONTEND_EVENT_* in obs-frontend-api.h order.
pub const EVENTS: [&str; 44] = [
    "OBS_FRONTEND_EVENT_STREAMING_STARTING",
    "OBS_FRONTEND_EVENT_STREAMING_STARTED",
    "OBS_FRONTEND_EVENT_STREAMING_STOPPING",
    "OBS_FRONTEND_EVENT_STREAMING_STOPPED",
    "OBS_FRONTEND_EVENT_RECORDING_STARTING",
    "OBS_FRONTEND_EVENT_RECORDING_STARTED",
    "OBS_FRONTEND_EVENT_RECORDING_STOPPING",
    "OBS_FRONTEND_EVENT_RECORDING_STOPPED",
    "OBS_FRONTEND_EVENT_SCENE_CHANGED",
    "OBS_FRONTEND_EVENT_SCENE_LIST_CHANGED",
    "OBS_FRONTEND_EVENT_TRANSITION_CHANGED",
    "OBS_FRONTEND_EVENT_TRANSITION_STOPPED",
    "OBS_FRONTEND_EVENT_TRANSITION_LIST_CHANGED",
    "OBS_FRONTEND_EVENT_SCENE_COLLECTION_CHANGED",
    "OBS_FRONTEND_EVENT_SCENE_COLLECTION_LIST_CHANGED",
    "OBS_FRONTEND_EVENT_PROFILE_CHANGED",
    "OBS_FRONTEND_EVENT_PROFILE_LIST_CHANGED",
    "OBS_FRONTEND_EVENT_EXIT",
    "OBS_FRONTEND_EVENT_REPLAY_BUFFER_STARTING",
    "OBS_FRONTEND_EVENT_REPLAY_BUFFER_STARTED",
    "OBS_FRONTEND_EVENT_REPLAY_BUFFER_STOPPING",
    "OBS_FRONTEND_EVENT_REPLAY_BUFFER_STOPPED",
    "OBS_FRONTEND_EVENT_STUDIO_MODE_ENABLED",
    "OBS_FRONTEND_EVENT_STUDIO_MODE_DISABLED",
    "OBS_FRONTEND_EVENT_PREVIEW_SCENE_CHANGED",
    "OBS_FRONTEND_EVENT_SCENE_COLLECTION_CLEANUP",
    "OBS_FRONTEND_EVENT_FINISHED_LOADING",
    "OBS_FRONTEND_EVENT_RECORDING_PAUSED",
    "OBS_FRONTEND_EVENT_RECORDING_UNPAUSED",
    "OBS_FRONTEND_EVENT_TRANSITION_DURATION_CHANGED",
    "OBS_FRONTEND_EVENT_REPLAY_BUFFER_SAVED",
    "OBS_FRONTEND_EVENT_VIRTUALCAM_STARTED",
    "OBS_FRONTEND_EVENT_VIRTUALCAM_STOPPED",
    "OBS_FRONTEND_EVENT_TBAR_VALUE_CHANGED",
    "OBS_FRONTEND_EVENT_SCENE_COLLECTION_CHANGING",
    "OBS_FRONTEND_EVENT_PROFILE_CHANGING",
    "OBS_FRONTEND_EVENT_SCRIPTING_SHUTDOWN",
    "OBS_FRONTEND_EVENT_PROFILE_RENAMED",
    "OBS_FRONTEND_EVENT_SCENE_COLLECTION_RENAMED",
    "OBS_FRONTEND_EVENT_THEME_CHANGED",
    "OBS_FRONTEND_EVENT_SCREENSHOT_TAKEN",
    "OBS_FRONTEND_EVENT_CANVAS_ADDED",
    "OBS_FRONTEND_EVENT_CANVAS_REMOVED",
    "OBS_FRONTEND_EVENT_REPLAY_BUFFER_SAVING",
];

pub fn event_id(name: &str) -> Option<i64> {
    EVENTS
        .iter()
        .position(|e| e.ends_with(name))
        .map(|i| i as i64)
}

impl Script {
    /// Loads and starts a script (OBS order: defaults → description → load → update).
    pub fn load(path: &Path, saved: Map<String, Value>, host: Rc<dyn Host>) -> Script {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let lua = Lua::new();
        lua.set_app_data(State {
            host: host.clone(),
            name: name.clone(),
            path: path.to_path_buf(),
            timers: RefCell::new(Vec::new()),
            events: RefCell::new(Vec::new()),
            hotkeys: RefCell::new(Vec::new()),
            start: Instant::now(),
        });
        let mut s = Script {
            path: path.to_path_buf(),
            name,
            lua,
            settings: Data::from_map(saved),
            description: String::new(),
            props: Vec::new(),
            error: None,
        };
        if let Err(e) = s.start() {
            let msg = e.to_string();
            host.log(LOG_WARNING, &s.name, &msg);
            s.error = Some(msg);
        }
        s
    }

    fn start(&mut self) -> mlua::Result<()> {
        install(&self.lua)?;
        let code = std::fs::read(&self.path).map_err(mlua::Error::external)?;
        self.lua
            .load(&code[..])
            .set_name(format!("@{}", self.name))
            .exec()?;
        self.call("script_defaults", self.settings.clone())?;
        if let Some(d) = self.global_fn("script_description") {
            self.description = d.call::<Option<String>>(())?.unwrap_or_default();
        }
        self.call("script_load", self.settings.clone())?;
        self.call("script_update", self.settings.clone())?;
        self.refresh_props();
        Ok(())
    }

    fn global_fn(&self, name: &str) -> Option<Function> {
        self.lua
            .globals()
            .get::<Option<Function>>(name)
            .ok()
            .flatten()
    }

    fn call(&self, name: &str, d: Data) -> mlua::Result<()> {
        if let Some(f) = self.global_fn(name) {
            f.call::<()>(d)?;
        }
        Ok(())
    }

    fn report(&self, r: mlua::Result<()>) {
        if let Err(e) = r {
            if let Some(s) = self.lua.app_data_ref::<State>() {
                s.host.log(LOG_WARNING, &self.name, &e.to_string());
            }
        }
    }

    /// Re-runs script_properties() (OBS does it whenever the panel is shown
    /// or a callback asks for a refresh).
    pub fn refresh_props(&mut self) {
        self.props.clear();
        if self.error.is_some() {
            return;
        }
        if let Some(f) = self.global_fn("script_properties") {
            match f.call::<Option<mlua::AnyUserData>>(()) {
                Ok(Some(u)) => {
                    if let Ok(p) = u.borrow::<Props>() {
                        self.props = p.0.borrow().clone();
                    }
                }
                Ok(None) => {}
                Err(e) => self.report(Err(e)),
            }
        }
    }

    /// The property panel changed a setting.
    pub fn set_setting(&mut self, key: &str, v: Value) {
        self.settings.set(key, v);
        let modified = self
            .props
            .iter()
            .find(|p| p.name == key)
            .and_then(|p| p.modified.clone());
        let mut refresh = false;
        if let Some(f) = modified {
            match f.call::<Option<bool>>((LV::Nil, LV::Nil, self.settings.clone())) {
                Ok(r) => refresh = r.unwrap_or(false),
                Err(e) => self.report(Err(e)),
            }
        }
        self.report(self.call("script_update", self.settings.clone()));
        if refresh {
            self.refresh_props();
        }
    }

    /// A property button was clicked.
    pub fn click(&mut self, idx: usize) {
        let Some(cb) = self.props.get(idx).and_then(|p| p.callback.clone()) else {
            return;
        };
        match cb.call::<Option<bool>>((LV::Nil, LV::Nil)) {
            Ok(Some(true)) => self.refresh_props(),
            Ok(_) => {}
            Err(e) => self.report(Err(e)),
        }
    }

    /// script_tick + timers; `dt` in seconds.
    pub fn tick(&mut self, dt: f64) {
        if self.error.is_some() {
            return;
        }
        if let Some(f) = self.global_fn("script_tick") {
            self.report(f.call::<()>(dt));
        }
        let due: Vec<Function> = {
            let s = self.lua.app_data_ref::<State>().unwrap();
            let now = s.now_ms();
            let mut t = s.timers.borrow_mut();
            t.retain(|x| !x.removed);
            let mut due = Vec::new();
            for x in t.iter_mut() {
                if now >= x.next {
                    x.next = (x.next + x.interval).max(now);
                    due.push(x.f.clone());
                }
            }
            due
        };
        for f in due {
            self.report(f.call::<()>(()));
        }
    }

    pub fn fire(&mut self, event: i64) {
        let cbs: Vec<Function> = self
            .lua
            .app_data_ref::<State>()
            .unwrap()
            .events
            .borrow()
            .clone();
        for f in cbs {
            self.report(f.call::<()>(event));
        }
    }

    /// A registered frontend hotkey was pressed / released.
    pub fn hotkey(&mut self, name: &str, pressed: bool) {
        let cbs: Vec<Function> = self
            .lua
            .app_data_ref::<State>()
            .unwrap()
            .hotkeys
            .borrow()
            .iter()
            .filter(|h| h.0 == name)
            .map(|h| h.1.clone())
            .collect();
        for f in cbs {
            self.report(f.call::<()>(pressed));
        }
    }

    /// script_save, then the settings to store.
    pub fn save(&self) -> Map<String, Value> {
        self.report(self.call("script_save", self.settings.clone()));
        self.settings.values()
    }

    pub fn unload(&mut self) {
        self.report(self.call("script_unload", self.settings.clone()));
        if let Some(s) = self.lua.app_data_ref::<State>() {
            s.timers.borrow_mut().clear();
            s.events.borrow_mut().clear();
        }
    }
}

pub mod python;
pub use python::PyScript;

/// A loaded script of either language (ツール → スクリプト).
pub enum AnyScript {
    Lua(Script),
    Python(PyScript),
}

impl AnyScript {
    /// `.py` runs in Python (`python` = OBS' Python install path), anything else in Lua.
    pub fn load(path: &Path, saved: Map<String, Value>, host: Rc<dyn Host>, python: &str) -> Self {
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("py"))
        {
            AnyScript::Python(PyScript::load(
                path,
                saved,
                host,
                &python::python_exe(python),
            ))
        } else {
            AnyScript::Lua(Script::load(path, saved, host))
        }
    }
    pub fn name(&self) -> &str {
        match self {
            Self::Lua(s) => &s.name,
            Self::Python(s) => &s.name,
        }
    }
    pub fn path(&self) -> &Path {
        match self {
            Self::Lua(s) => &s.path,
            Self::Python(s) => &s.path,
        }
    }
    pub fn description(&self) -> &str {
        match self {
            Self::Lua(s) => &s.description,
            Self::Python(s) => &s.description,
        }
    }
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Lua(s) => s.error.as_deref(),
            Self::Python(s) => s.error.as_deref(),
        }
    }
    pub fn props(&self) -> &[Prop] {
        match self {
            Self::Lua(s) => &s.props,
            Self::Python(s) => &s.props,
        }
    }
    pub fn merged(&self) -> Map<String, Value> {
        match self {
            Self::Lua(s) => s.settings.merged(),
            Self::Python(s) => s.merged(),
        }
    }
    pub fn set_setting(&mut self, k: &str, v: Value) {
        match self {
            Self::Lua(s) => s.set_setting(k, v),
            Self::Python(s) => s.set_setting(k, v),
        }
    }
    pub fn click(&mut self, i: usize) {
        match self {
            Self::Lua(s) => s.click(i),
            Self::Python(s) => s.click(i),
        }
    }
    pub fn tick(&mut self, dt: f64) {
        match self {
            Self::Lua(s) => s.tick(dt),
            Self::Python(s) => s.tick(dt),
        }
    }
    pub fn fire(&mut self, e: i64) {
        match self {
            Self::Lua(s) => s.fire(e),
            Self::Python(s) => s.fire(e),
        }
    }
    pub fn hotkey(&mut self, name: &str, pressed: bool) {
        match self {
            Self::Lua(s) => s.hotkey(name, pressed),
            Self::Python(s) => s.hotkey(name, pressed),
        }
    }
    pub fn refresh_props(&mut self) {
        match self {
            Self::Lua(s) => s.refresh_props(),
            Self::Python(s) => s.refresh_props(),
        }
    }
    pub fn save(&mut self) -> Map<String, Value> {
        match self {
            Self::Lua(s) => s.save(),
            Self::Python(s) => s.save(),
        }
    }
    pub fn unload(&mut self) {
        match self {
            Self::Lua(s) => s.unload(),
            Self::Python(s) => s.unload(),
        }
    }
}

#[cfg(test)]
mod tests;
