//! Lua scripting (port of deps/obs-scripting obs-scripting-lua.c and the
//! frontend "Scripts" tool) with the most used part of the `obslua` API.
//!
//! The runtime is Lua 5.4 instead of LuaJIT; `unpack`/`loadstring` shims
//! cover the usual 5.1 idioms. Objects (sources, scenes, scene items,
//! data) are plain handles that look the object up by name on every call,
//! so a script never holds a dangling pointer and `*_release` is a no-op.
//!
//! Script settings are kept where OBS keeps them: in the scene collection,
//! `modules["scripts-tool"] = [{path, settings}]`.

use crate::SceneCollection;
use mlua::{Function, Lua, MultiValue, RegistryKey, Table, UserData, Value as LValue};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// What a script can ask the frontend to do (obs_frontend_* that need more
/// than the collection).
pub trait FrontendHost {
    fn collection(&self) -> parking_lot::MutexGuard<'_, SceneCollection>;
    /// "streaming" | "recording" | "replay_buffer" -> active?
    fn output_active(&self, which: &str) -> bool;
    fn output_set(&self, which: &str, on: bool);
    fn replay_save(&self);
    /// switch program (transition) to the scene
    fn set_program_scene(&self, scene: &str);
    fn studio_mode(&self) -> bool;
}

/// One property of script_properties (obs_properties_t subset).
#[derive(Clone, Debug, PartialEq)]
pub enum PropKind {
    Text {
        multiline: bool,
        password: bool,
    },
    Int {
        min: i64,
        max: i64,
        step: i64,
        slider: bool,
    },
    Float {
        min: f64,
        max: f64,
        step: f64,
        slider: bool,
    },
    Bool,
    List {
        editable: bool,
        items: Vec<(String, String)>,
    },
    Button,
    Path {
        filter: String,
    },
    Color,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Prop {
    pub name: String,
    pub desc: String,
    pub kind: PropKind,
}

#[derive(Default)]
struct PropsData {
    props: Vec<Prop>,
    /// button name -> callback
    buttons: Vec<(String, RegistryKey)>,
}

#[derive(Clone)]
struct Props(Rc<RefCell<PropsData>>);
impl UserData for Props {}

#[derive(Clone)]
struct PropRef(Rc<RefCell<PropsData>>, usize);
impl UserData for PropRef {}

#[derive(Clone)]
struct Data(Rc<RefCell<Map<String, Value>>>);
impl UserData for Data {}

#[derive(Clone)]
struct DataArray(Rc<RefCell<Vec<Value>>>);
impl UserData for DataArray {}

#[derive(Clone)]
struct SourceH(String);
impl UserData for SourceH {}

#[derive(Clone)]
struct SceneH(String);
impl UserData for SceneH {}

#[derive(Clone)]
struct ItemH(String, i64);
impl UserData for ItemH {}

struct Ctx {
    host: Rc<dyn FrontendHost>,
    timers: RefCell<Vec<(RegistryKey, f64, f64)>>, // (fn, interval ms, elapsed)
    events: RefCell<Vec<RegistryKey>>,
    log: RefCell<Vec<String>>,
}

pub struct Script {
    pub path: String,
    lua: Lua,
    pub settings: Map<String, Value>,
    pub description: String,
    pub error: Option<String>,
}

/// obs_frontend_event values (obs-frontend-api.h)
pub mod events {
    pub const STREAMING_STARTING: i64 = 0;
    pub const STREAMING_STARTED: i64 = 1;
    pub const STREAMING_STOPPING: i64 = 2;
    pub const STREAMING_STOPPED: i64 = 3;
    pub const RECORDING_STARTING: i64 = 4;
    pub const RECORDING_STARTED: i64 = 5;
    pub const RECORDING_STOPPING: i64 = 6;
    pub const RECORDING_STOPPED: i64 = 7;
    pub const SCENE_CHANGED: i64 = 8;
    pub const SCENE_LIST_CHANGED: i64 = 9;
    pub const TRANSITION_CHANGED: i64 = 10;
    pub const TRANSITION_STOPPED: i64 = 11;
    pub const TRANSITION_LIST_CHANGED: i64 = 12;
    pub const SCENE_COLLECTION_CHANGED: i64 = 13;
    pub const SCENE_COLLECTION_LIST_CHANGED: i64 = 14;
    pub const PROFILE_CHANGED: i64 = 15;
    pub const PROFILE_LIST_CHANGED: i64 = 16;
    pub const EXIT: i64 = 17;
    pub const REPLAY_BUFFER_STARTING: i64 = 18;
    pub const REPLAY_BUFFER_STARTED: i64 = 19;
    pub const REPLAY_BUFFER_STOPPING: i64 = 20;
    pub const REPLAY_BUFFER_STOPPED: i64 = 21;
    pub const STUDIO_MODE_ENABLED: i64 = 22;
    pub const STUDIO_MODE_DISABLED: i64 = 23;
    pub const PREVIEW_SCENE_CHANGED: i64 = 24;
    pub const FINISHED_LOADING: i64 = 26;
    pub const RECORDING_PAUSED: i64 = 27;
    pub const RECORDING_UNPAUSED: i64 = 28;
    pub const REPLAY_BUFFER_SAVED: i64 = 30;
}

fn json_to_lua(lua: &Lua, v: &Value) -> mlua::Result<LValue> {
    Ok(match v {
        Value::Null => LValue::Nil,
        Value::Bool(b) => LValue::Boolean(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                LValue::Integer(i)
            } else {
                LValue::Number(n.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(s) => LValue::String(lua.create_string(s)?),
        _ => LValue::Nil,
    })
}

fn ctx(lua: &Lua) -> mlua::AppDataRef<'_, Ctx> {
    lua.app_data_ref::<Ctx>().expect("script context")
}

fn with_coll<R>(lua: &Lua, f: impl FnOnce(&mut SceneCollection) -> R) -> R {
    let host = ctx(lua).host.clone();
    let mut g = host.collection();
    f(&mut g)
}

fn install_api(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    let o = lua.create_table()?;

    // ---------------- constants
    for (k, v) in [
        ("LOG_ERROR", 100),
        ("LOG_WARNING", 200),
        ("LOG_INFO", 300),
        ("LOG_DEBUG", 400),
        ("OBS_TEXT_DEFAULT", 0),
        ("OBS_TEXT_PASSWORD", 1),
        ("OBS_TEXT_MULTILINE", 2),
        ("OBS_COMBO_TYPE_EDITABLE", 1),
        ("OBS_COMBO_TYPE_LIST", 2),
        ("OBS_COMBO_FORMAT_INT", 1),
        ("OBS_COMBO_FORMAT_FLOAT", 2),
        ("OBS_COMBO_FORMAT_STRING", 3),
        ("OBS_PATH_FILE", 0),
        ("OBS_PATH_FILE_SAVE", 1),
        ("OBS_PATH_DIRECTORY", 2),
    ] {
        o.set(k, v)?;
    }
    use events::*;
    for (k, v) in [
        ("OBS_FRONTEND_EVENT_STREAMING_STARTING", STREAMING_STARTING),
        ("OBS_FRONTEND_EVENT_STREAMING_STARTED", STREAMING_STARTED),
        ("OBS_FRONTEND_EVENT_STREAMING_STOPPING", STREAMING_STOPPING),
        ("OBS_FRONTEND_EVENT_STREAMING_STOPPED", STREAMING_STOPPED),
        ("OBS_FRONTEND_EVENT_RECORDING_STARTING", RECORDING_STARTING),
        ("OBS_FRONTEND_EVENT_RECORDING_STARTED", RECORDING_STARTED),
        ("OBS_FRONTEND_EVENT_RECORDING_STOPPING", RECORDING_STOPPING),
        ("OBS_FRONTEND_EVENT_RECORDING_STOPPED", RECORDING_STOPPED),
        ("OBS_FRONTEND_EVENT_SCENE_CHANGED", SCENE_CHANGED),
        ("OBS_FRONTEND_EVENT_SCENE_LIST_CHANGED", SCENE_LIST_CHANGED),
        ("OBS_FRONTEND_EVENT_TRANSITION_CHANGED", TRANSITION_CHANGED),
        ("OBS_FRONTEND_EVENT_TRANSITION_STOPPED", TRANSITION_STOPPED),
        (
            "OBS_FRONTEND_EVENT_TRANSITION_LIST_CHANGED",
            TRANSITION_LIST_CHANGED,
        ),
        (
            "OBS_FRONTEND_EVENT_SCENE_COLLECTION_CHANGED",
            SCENE_COLLECTION_CHANGED,
        ),
        (
            "OBS_FRONTEND_EVENT_SCENE_COLLECTION_LIST_CHANGED",
            SCENE_COLLECTION_LIST_CHANGED,
        ),
        ("OBS_FRONTEND_EVENT_PROFILE_CHANGED", PROFILE_CHANGED),
        (
            "OBS_FRONTEND_EVENT_PROFILE_LIST_CHANGED",
            PROFILE_LIST_CHANGED,
        ),
        ("OBS_FRONTEND_EVENT_EXIT", EXIT),
        (
            "OBS_FRONTEND_EVENT_REPLAY_BUFFER_STARTING",
            REPLAY_BUFFER_STARTING,
        ),
        (
            "OBS_FRONTEND_EVENT_REPLAY_BUFFER_STARTED",
            REPLAY_BUFFER_STARTED,
        ),
        (
            "OBS_FRONTEND_EVENT_REPLAY_BUFFER_STOPPING",
            REPLAY_BUFFER_STOPPING,
        ),
        (
            "OBS_FRONTEND_EVENT_REPLAY_BUFFER_STOPPED",
            REPLAY_BUFFER_STOPPED,
        ),
        (
            "OBS_FRONTEND_EVENT_STUDIO_MODE_ENABLED",
            STUDIO_MODE_ENABLED,
        ),
        (
            "OBS_FRONTEND_EVENT_STUDIO_MODE_DISABLED",
            STUDIO_MODE_DISABLED,
        ),
        (
            "OBS_FRONTEND_EVENT_PREVIEW_SCENE_CHANGED",
            PREVIEW_SCENE_CHANGED,
        ),
        ("OBS_FRONTEND_EVENT_FINISHED_LOADING", FINISHED_LOADING),
        ("OBS_FRONTEND_EVENT_RECORDING_PAUSED", RECORDING_PAUSED),
        ("OBS_FRONTEND_EVENT_RECORDING_UNPAUSED", RECORDING_UNPAUSED),
        (
            "OBS_FRONTEND_EVENT_REPLAY_BUFFER_SAVED",
            REPLAY_BUFFER_SAVED,
        ),
    ] {
        o.set(k, v)?;
    }

    // ---------------- obs_data
    o.set(
        "obs_data_create",
        lua.create_function(|_, ()| Ok(Data(Default::default())))?,
    )?;
    o.set(
        "obs_data_create_from_json",
        lua.create_function(|_, s: String| {
            let m = serde_json::from_str::<Value>(&s)
                .ok()
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            Ok(Data(Rc::new(RefCell::new(m))))
        })?,
    )?;
    o.set(
        "obs_data_get_json",
        lua.create_function(|_, d: mlua::UserDataRef<Data>| {
            Ok(Value::Object(d.0.borrow().clone()).to_string())
        })?,
    )?;
    for name in [
        "obs_data_release",
        "obs_source_release",
        "obs_scene_release",
        "source_list_release",
        "sceneitem_list_release",
        "obs_properties_destroy",
        "obs_data_array_release",
        "obs_sceneitem_release",
    ] {
        o.set(name, lua.create_function(|_, _: MultiValue| Ok(()))?)?;
    }
    let setter = |lua: &Lua, conv: fn(&LValue) -> Value| {
        lua.create_function(
            move |_, (d, k, v): (mlua::UserDataRef<Data>, String, LValue)| {
                d.0.borrow_mut().insert(k, conv(&v));
                Ok(())
            },
        )
    };
    let to_str = |v: &LValue| {
        Value::String(
            v.as_string()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default(),
        )
    };
    let to_int = |v: &LValue| {
        Value::from(
            v.as_i64()
                .or_else(|| v.as_f64().map(|f| f as i64))
                .unwrap_or(0),
        )
    };
    let to_f = |v: &LValue| {
        Value::from(
            v.as_f64()
                .or_else(|| v.as_i64().map(|i| i as f64))
                .unwrap_or(0.0),
        )
    };
    let to_b = |v: &LValue| Value::Bool(v.as_boolean().unwrap_or(false));
    o.set("obs_data_set_string", setter(lua, to_str)?)?;
    o.set("obs_data_set_int", setter(lua, to_int)?)?;
    o.set("obs_data_set_double", setter(lua, to_f)?)?;
    o.set("obs_data_set_bool", setter(lua, to_b)?)?;
    // defaults live under a hidden key, read as fallback (obs_data defaults)
    let def_setter = |lua: &Lua, conv: fn(&LValue) -> Value| {
        lua.create_function(
            move |_, (d, k, v): (mlua::UserDataRef<Data>, String, LValue)| {
                let mut m = d.0.borrow_mut();
                let defs = m
                    .entry("\u{1}defaults")
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(o) = defs.as_object_mut() {
                    o.insert(k, conv(&v));
                }
                Ok(())
            },
        )
    };
    o.set("obs_data_set_default_string", def_setter(lua, to_str)?)?;
    o.set("obs_data_set_default_int", def_setter(lua, to_int)?)?;
    o.set("obs_data_set_default_double", def_setter(lua, to_f)?)?;
    o.set("obs_data_set_default_bool", def_setter(lua, to_b)?)?;
    fn lookup(d: &Map<String, Value>, k: &str) -> Option<Value> {
        d.get(k)
            .cloned()
            .or_else(|| d.get("\u{1}defaults").and_then(|x| x.get(k)).cloned())
    }
    o.set(
        "obs_data_get_string",
        lua.create_function(|_, (d, k): (mlua::UserDataRef<Data>, String)| {
            Ok(lookup(&d.0.borrow(), &k)
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default())
        })?,
    )?;
    o.set(
        "obs_data_get_int",
        lua.create_function(|_, (d, k): (mlua::UserDataRef<Data>, String)| {
            Ok(lookup(&d.0.borrow(), &k)
                .and_then(|v| v.as_i64().or(v.as_f64().map(|f| f as i64)))
                .unwrap_or(0))
        })?,
    )?;
    o.set(
        "obs_data_get_double",
        lua.create_function(|_, (d, k): (mlua::UserDataRef<Data>, String)| {
            Ok(lookup(&d.0.borrow(), &k)
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0))
        })?,
    )?;
    o.set(
        "obs_data_get_bool",
        lua.create_function(|_, (d, k): (mlua::UserDataRef<Data>, String)| {
            Ok(lookup(&d.0.borrow(), &k)
                .and_then(|v| v.as_bool())
                .unwrap_or(false))
        })?,
    )?;
    o.set(
        "obs_data_get_array",
        lua.create_function(|_, (d, k): (mlua::UserDataRef<Data>, String)| {
            let v =
                d.0.borrow()
                    .get(&k)
                    .and_then(|v| v.as_array().cloned())
                    .unwrap_or_default();
            Ok(DataArray(Rc::new(RefCell::new(v))))
        })?,
    )?;
    o.set(
        "obs_data_array_count",
        lua.create_function(|_, a: mlua::UserDataRef<DataArray>| Ok(a.0.borrow().len()))?,
    )?;
    o.set(
        "obs_data_array_item",
        lua.create_function(|_, (a, i): (mlua::UserDataRef<DataArray>, usize)| {
            let m =
                a.0.borrow()
                    .get(i)
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
            Ok(Data(Rc::new(RefCell::new(m))))
        })?,
    )?;

    // ---------------- sources
    o.set(
        "obs_get_source_by_name",
        lua.create_function(|lua, name: String| {
            let found = with_coll(lua, |c| {
                c.source(&name).is_some() || c.global_audio.iter().any(|(_, s)| s.name == name)
            });
            Ok(found.then_some(SourceH(name)))
        })?,
    )?;
    o.set(
        "obs_source_get_name",
        lua.create_function(|_, s: mlua::UserDataRef<SourceH>| Ok(s.0.clone()))?,
    )?;
    o.set(
        "obs_source_get_id",
        lua.create_function(|lua, s: mlua::UserDataRef<SourceH>| {
            Ok(with_coll(lua, |c| {
                c.source(&s.0).map(|x| x.id.clone()).unwrap_or_default()
            }))
        })?,
    )?;
    o.set(
        "obs_source_get_unversioned_id",
        lua.create_function(|lua, s: mlua::UserDataRef<SourceH>| {
            let id = with_coll(lua, |c| {
                c.source(&s.0).map(|x| x.id.clone()).unwrap_or_default()
            });
            let un = id
                .trim_end_matches(|ch: char| ch.is_ascii_digit())
                .trim_end_matches("_v")
                .to_string();
            Ok(un)
        })?,
    )?;
    o.set(
        "obs_source_get_settings",
        lua.create_function(|lua, s: mlua::UserDataRef<SourceH>| {
            let m = with_coll(lua, |c| {
                c.source(&s.0)
                    .map(|x| x.settings.clone())
                    .unwrap_or_default()
            });
            Ok(Data(Rc::new(RefCell::new(m))))
        })?,
    )?;
    o.set(
        "obs_source_update",
        lua.create_function(
            |lua, (s, d): (mlua::UserDataRef<SourceH>, mlua::UserDataRef<Data>)| {
                let upd = d.0.borrow().clone();
                with_coll(lua, |c| {
                    if let Some(x) = c.source_mut(&s.0) {
                        for (k, v) in upd {
                            if !k.starts_with('\u{1}') {
                                x.settings.insert(k, v);
                            }
                        }
                    }
                });
                Ok(())
            },
        )?,
    )?;
    let src_field = |lua: &Lua, get: fn(&crate::Source) -> LValue| {
        lua.create_function(move |lua, s: mlua::UserDataRef<SourceH>| {
            Ok(with_coll(lua, |c| {
                c.source(&s.0)
                    .or_else(|| {
                        c.global_audio
                            .iter()
                            .map(|(_, x)| x)
                            .find(|x| x.name == s.0)
                    })
                    .map(get)
                    .unwrap_or(LValue::Nil)
            }))
        })
    };
    o.set(
        "obs_source_enabled",
        src_field(lua, |s| LValue::Boolean(s.enabled))?,
    )?;
    o.set(
        "obs_source_muted",
        src_field(lua, |s| LValue::Boolean(s.muted))?,
    )?;
    o.set(
        "obs_source_get_volume",
        src_field(lua, |s| LValue::Number(s.volume as f64))?,
    )?;
    let src_set = |lua: &Lua, set: fn(&mut crate::Source, &LValue)| {
        lua.create_function(move |lua, (s, v): (mlua::UserDataRef<SourceH>, LValue)| {
            with_coll(lua, |c| {
                let name = s.0.clone();
                if let Some(x) = c.source_mut(&name) {
                    set(x, &v);
                } else if let Some((_, x)) = c.global_audio.iter_mut().find(|(_, x)| x.name == name)
                {
                    set(x, &v);
                }
            });
            Ok(())
        })
    };
    o.set(
        "obs_source_set_enabled",
        src_set(lua, |s, v| s.enabled = v.as_boolean().unwrap_or(true))?,
    )?;
    o.set(
        "obs_source_set_muted",
        src_set(lua, |s, v| s.muted = v.as_boolean().unwrap_or(false))?,
    )?;
    o.set(
        "obs_source_set_volume",
        src_set(lua, |s, v| {
            s.volume = v.as_f64().or(v.as_i64().map(|i| i as f64)).unwrap_or(1.0) as f32
        })?,
    )?;
    o.set(
        "obs_enum_sources",
        lua.create_function(|lua, ()| {
            let names: Vec<String> = with_coll(lua, |c| {
                c.sources
                    .iter()
                    .filter(|s| {
                        !matches!(s.kind, crate::SourceKind::Scene | crate::SourceKind::Group)
                    })
                    .map(|s| s.name.clone())
                    .collect()
            });
            lua.create_sequence_from(names.into_iter().map(SourceH))
        })?,
    )?;

    // ---------------- scenes / items
    o.set(
        "obs_frontend_get_scene_names",
        lua.create_function(|lua, ()| {
            let v = with_coll(lua, |c| c.scene_order.clone());
            lua.create_sequence_from(v)
        })?,
    )?;
    o.set(
        "obs_frontend_get_scenes",
        lua.create_function(|lua, ()| {
            let v = with_coll(lua, |c| c.scene_order.clone());
            lua.create_sequence_from(v.into_iter().map(SourceH))
        })?,
    )?;
    o.set(
        "obs_frontend_get_current_scene",
        lua.create_function(|lua, ()| {
            Ok(SourceH(with_coll(lua, |c| c.current_program_scene.clone())))
        })?,
    )?;
    o.set(
        "obs_frontend_get_current_preview_scene",
        lua.create_function(|lua, ()| {
            let studio = ctx(lua).host.studio_mode();
            Ok(studio.then(|| SourceH(with_coll(lua, |c| c.current_scene.clone()))))
        })?,
    )?;
    o.set(
        "obs_frontend_set_current_scene",
        lua.create_function(|lua, s: mlua::UserDataRef<SourceH>| {
            let name = s.0.clone();
            if with_coll(lua, |c| c.scene(&name).is_some()) {
                if !ctx(lua).host.studio_mode() {
                    with_coll(lua, |c| c.current_scene = name.clone());
                }
                ctx(lua).host.set_program_scene(&name);
            }
            Ok(())
        })?,
    )?;
    o.set(
        "obs_frontend_set_current_preview_scene",
        lua.create_function(|lua, s: mlua::UserDataRef<SourceH>| {
            let name = s.0.clone();
            with_coll(lua, |c| {
                if c.scene(&name).is_some() {
                    c.current_scene = name;
                }
            });
            Ok(())
        })?,
    )?;
    o.set(
        "obs_scene_from_source",
        lua.create_function(|lua, s: mlua::UserDataRef<SourceH>| {
            Ok(with_coll(lua, |c| c.scene(&s.0).is_some()).then(|| SceneH(s.0.clone())))
        })?,
    )?;
    o.set(
        "obs_group_from_source",
        lua.create_function(|lua, s: mlua::UserDataRef<SourceH>| {
            Ok(with_coll(lua, |c| c.scene(&s.0).is_some()).then(|| SceneH(s.0.clone())))
        })?,
    )?;
    o.set(
        "obs_scene_get_source",
        lua.create_function(|_, s: mlua::UserDataRef<SceneH>| Ok(SourceH(s.0.clone())))?,
    )?;
    o.set(
        "obs_scene_find_source",
        lua.create_function(|lua, (s, name): (mlua::UserDataRef<SceneH>, String)| {
            Ok(with_coll(lua, |c| {
                c.scene(&s.0)
                    .and_then(|sc| sc.items.iter().find(|i| i.source == name))
                    .map(|i| ItemH(s.0.clone(), i.id))
            }))
        })?,
    )?;
    o.set(
        "obs_scene_find_source_recursive",
        lua.create_function(|lua, (s, name): (mlua::UserDataRef<SceneH>, String)| {
            Ok(with_coll(lua, |c| {
                fn find(
                    c: &SceneCollection,
                    scene: &str,
                    name: &str,
                    d: u32,
                ) -> Option<(String, i64)> {
                    if d > 8 {
                        return None;
                    }
                    let sc = c.scene(scene)?;
                    if let Some(i) = sc.items.iter().find(|i| i.source == name) {
                        return Some((scene.to_string(), i.id));
                    }
                    sc.items
                        .iter()
                        .find_map(|i| find(c, &i.source, name, d + 1))
                }
                find(c, &s.0, &name, 0).map(|(sc, id)| ItemH(sc, id))
            }))
        })?,
    )?;
    o.set(
        "obs_scene_enum_items",
        lua.create_function(|lua, s: mlua::UserDataRef<SceneH>| {
            let ids: Vec<i64> = with_coll(lua, |c| {
                c.scene(&s.0)
                    .map(|sc| sc.items.iter().map(|i| i.id).collect())
                    .unwrap_or_default()
            });
            lua.create_sequence_from(ids.into_iter().map(|id| ItemH(s.0.clone(), id)))
        })?,
    )?;
    let item_get = |lua: &Lua, get: fn(&crate::SceneItem) -> LValue| {
        lua.create_function(move |lua, it: mlua::UserDataRef<ItemH>| {
            Ok(with_coll(lua, |c| {
                c.scene(&it.0)
                    .and_then(|s| s.items.iter().find(|i| i.id == it.1))
                    .map(get)
                    .unwrap_or(LValue::Nil)
            }))
        })
    };
    o.set(
        "obs_sceneitem_visible",
        item_get(lua, |i| LValue::Boolean(i.visible))?,
    )?;
    o.set(
        "obs_sceneitem_locked",
        item_get(lua, |i| LValue::Boolean(i.locked))?,
    )?;
    o.set(
        "obs_sceneitem_get_id",
        item_get(lua, |i| LValue::Integer(i.id))?,
    )?;
    o.set(
        "obs_sceneitem_get_source",
        lua.create_function(|lua, it: mlua::UserDataRef<ItemH>| {
            Ok(with_coll(lua, |c| {
                c.scene(&it.0)
                    .and_then(|s| s.items.iter().find(|i| i.id == it.1))
                    .map(|i| SourceH(i.source.clone()))
            }))
        })?,
    )?;
    let item_set = |lua: &Lua, set: fn(&mut crate::SceneItem, &LValue)| {
        lua.create_function(move |lua, (it, v): (mlua::UserDataRef<ItemH>, LValue)| {
            with_coll(lua, |c| {
                if let Some(i) = c.scene_mut(&it.0).and_then(|s| s.item_mut(it.1)) {
                    set(i, &v);
                    i.last_width = u32::MAX;
                }
            });
            Ok(())
        })
    };
    o.set(
        "obs_sceneitem_set_visible",
        item_set(lua, |i, v| i.visible = v.as_boolean().unwrap_or(true))?,
    )?;
    o.set(
        "obs_sceneitem_set_locked",
        item_set(lua, |i, v| i.locked = v.as_boolean().unwrap_or(false))?,
    )?;
    o.set(
        "obs_sceneitem_set_rot",
        item_set(lua, |i, v| {
            i.rot = v.as_f64().or(v.as_i64().map(|x| x as f64)).unwrap_or(0.0) as f32
        })?,
    )?;
    o.set(
        "obs_sceneitem_get_rot",
        item_get(lua, |i| LValue::Number(i.rot as f64))?,
    )?;
    // vec2 as a table {x=, y=} (obslua uses a vec2 userdata with x/y fields)
    o.set(
        "vec2",
        lua.create_function(|lua, ()| {
            let t = lua.create_table()?;
            t.set("x", 0.0)?;
            t.set("y", 0.0)?;
            Ok(t)
        })?,
    )?;
    o.set(
        "obs_sceneitem_get_pos",
        lua.create_function(|lua, (it, out): (mlua::UserDataRef<ItemH>, Table)| {
            let p = with_coll(lua, |c| {
                c.scene(&it.0)
                    .and_then(|s| s.items.iter().find(|i| i.id == it.1))
                    .map(|i| i.pos)
            });
            if let Some(p) = p {
                out.set("x", p.x)?;
                out.set("y", p.y)?;
            }
            Ok(())
        })?,
    )?;
    o.set(
        "obs_sceneitem_set_pos",
        lua.create_function(|lua, (it, v): (mlua::UserDataRef<ItemH>, Table)| {
            let (x, y): (f32, f32) = (v.get("x").unwrap_or(0.0), v.get("y").unwrap_or(0.0));
            with_coll(lua, |c| {
                if let Some(i) = c.scene_mut(&it.0).and_then(|s| s.item_mut(it.1)) {
                    i.pos = crate::Vec2::new(x, y);
                    i.last_width = u32::MAX;
                }
            });
            Ok(())
        })?,
    )?;
    o.set(
        "obs_sceneitem_get_scale",
        lua.create_function(|lua, (it, out): (mlua::UserDataRef<ItemH>, Table)| {
            let p = with_coll(lua, |c| {
                c.scene(&it.0)
                    .and_then(|s| s.items.iter().find(|i| i.id == it.1))
                    .map(|i| i.scale)
            });
            if let Some(p) = p {
                out.set("x", p.x)?;
                out.set("y", p.y)?;
            }
            Ok(())
        })?,
    )?;
    o.set(
        "obs_sceneitem_set_scale",
        lua.create_function(|lua, (it, v): (mlua::UserDataRef<ItemH>, Table)| {
            let (x, y): (f32, f32) = (v.get("x").unwrap_or(1.0), v.get("y").unwrap_or(1.0));
            with_coll(lua, |c| {
                if let Some(i) = c.scene_mut(&it.0).and_then(|s| s.item_mut(it.1)) {
                    i.scale = crate::Vec2::new(x, y);
                    i.last_width = u32::MAX;
                }
            });
            Ok(())
        })?,
    )?;

    // ---------------- outputs
    for (fname, which, on) in [
        ("obs_frontend_streaming_start", "streaming", true),
        ("obs_frontend_streaming_stop", "streaming", false),
        ("obs_frontend_recording_start", "recording", true),
        ("obs_frontend_recording_stop", "recording", false),
        ("obs_frontend_replay_buffer_start", "replay_buffer", true),
        ("obs_frontend_replay_buffer_stop", "replay_buffer", false),
    ] {
        o.set(
            fname,
            lua.create_function(move |lua, ()| {
                ctx(lua).host.output_set(which, on);
                Ok(())
            })?,
        )?;
    }
    for (fname, which) in [
        ("obs_frontend_streaming_active", "streaming"),
        ("obs_frontend_recording_active", "recording"),
        ("obs_frontend_replay_buffer_active", "replay_buffer"),
    ] {
        o.set(
            fname,
            lua.create_function(move |lua, ()| Ok(ctx(lua).host.output_active(which)))?,
        )?;
    }
    o.set(
        "obs_frontend_replay_buffer_save",
        lua.create_function(|lua, ()| {
            ctx(lua).host.replay_save();
            Ok(())
        })?,
    )?;
    o.set(
        "obs_frontend_preview_program_mode_active",
        lua.create_function(|lua, ()| Ok(ctx(lua).host.studio_mode()))?,
    )?;
    o.set(
        "obs_frontend_add_event_callback",
        lua.create_function(|lua, f: Function| {
            let k = lua.create_registry_value(f)?;
            ctx(lua).events.borrow_mut().push(k);
            Ok(())
        })?,
    )?;
    o.set(
        "obs_frontend_remove_event_callback",
        lua.create_function(|lua, f: Function| {
            ctx(lua).events.borrow_mut().retain(|k| {
                lua.registry_value::<Function>(k)
                    .map(|g| g != f)
                    .unwrap_or(false)
            });
            Ok(())
        })?,
    )?;

    // ---------------- timers / log
    o.set(
        "timer_add",
        lua.create_function(|lua, (f, ms): (Function, f64)| {
            let k = lua.create_registry_value(f)?;
            ctx(lua).timers.borrow_mut().push((k, ms.max(1.0), 0.0));
            Ok(())
        })?,
    )?;
    o.set(
        "timer_remove",
        lua.create_function(|lua, f: Function| {
            ctx(lua).timers.borrow_mut().retain(|(k, _, _)| {
                lua.registry_value::<Function>(k)
                    .map(|g| g != f)
                    .unwrap_or(false)
            });
            Ok(())
        })?,
    )?;
    o.set(
        "script_log",
        lua.create_function(|lua, (level, msg): (i64, String)| {
            let lv = match level {
                100 => "error",
                200 => "warning",
                400 => "debug",
                _ => "info",
            };
            ctx(lua).log.borrow_mut().push(format!("[{lv}] {msg}"));
            Ok(())
        })?,
    )?;
    o.set(
        "obs_get_version_string",
        lua.create_function(|_, ()| Ok("31.0.0 (obs-rust)"))?,
    )?;
    o.set(
        "os_gettime_ns",
        lua.create_function(|_, ()| {
            Ok(std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as i64)
                .unwrap_or(0))
        })?,
    )?;

    // ---------------- properties
    o.set(
        "obs_properties_create",
        lua.create_function(|_, ()| Ok(Props(Default::default())))?,
    )?;
    let add = |lua: &Lua, mk: fn(&MultiValue) -> PropKind| {
        lua.create_function(move |_, args: MultiValue| {
            let mut it = args.iter();
            let props = match it.next() {
                Some(LValue::UserData(u)) => u.borrow::<Props>()?.clone(),
                _ => return Err(mlua::Error::runtime("properties expected")),
            };
            let s = |v: Option<&LValue>| {
                v.and_then(|v| v.as_string())
                    .map(|s| s.to_string_lossy())
                    .unwrap_or_default()
            };
            let name = s(it.next());
            let desc = s(it.next());
            let rest: MultiValue = it.cloned().collect();
            let kind = mk(&rest);
            let mut d = props.0.borrow_mut();
            d.props.push(Prop { name, desc, kind });
            Ok(PropRef(props.0.clone(), d.props.len() - 1))
        })
    };
    let n = |m: &MultiValue, i: usize, d: f64| {
        m.get(i)
            .and_then(|v| v.as_f64().or(v.as_i64().map(|x| x as f64)))
            .unwrap_or(d)
    };
    let _ = n;
    o.set(
        "obs_properties_add_text",
        add(lua, |m| {
            let t = m.front().and_then(|v| v.as_i64()).unwrap_or(0);
            PropKind::Text {
                multiline: t == 2,
                password: t == 1,
            }
        })?,
    )?;
    fn num(m: &MultiValue, i: usize, d: f64) -> f64 {
        m.get(i)
            .and_then(|v| v.as_f64().or(v.as_i64().map(|x| x as f64)))
            .unwrap_or(d)
    }
    o.set(
        "obs_properties_add_int",
        add(lua, |m| PropKind::Int {
            min: num(m, 0, 0.0) as i64,
            max: num(m, 1, 100.0) as i64,
            step: num(m, 2, 1.0) as i64,
            slider: false,
        })?,
    )?;
    o.set(
        "obs_properties_add_int_slider",
        add(lua, |m| PropKind::Int {
            min: num(m, 0, 0.0) as i64,
            max: num(m, 1, 100.0) as i64,
            step: num(m, 2, 1.0) as i64,
            slider: true,
        })?,
    )?;
    o.set(
        "obs_properties_add_float",
        add(lua, |m| PropKind::Float {
            min: num(m, 0, 0.0),
            max: num(m, 1, 100.0),
            step: num(m, 2, 0.1),
            slider: false,
        })?,
    )?;
    o.set(
        "obs_properties_add_float_slider",
        add(lua, |m| PropKind::Float {
            min: num(m, 0, 0.0),
            max: num(m, 1, 100.0),
            step: num(m, 2, 0.1),
            slider: true,
        })?,
    )?;
    o.set("obs_properties_add_bool", add(lua, |_| PropKind::Bool)?)?;
    o.set("obs_properties_add_color", add(lua, |_| PropKind::Color)?)?;
    o.set(
        "obs_properties_add_list",
        add(lua, |m| PropKind::List {
            editable: m.front().and_then(|v| v.as_i64()) == Some(1),
            items: Vec::new(),
        })?,
    )?;
    o.set(
        "obs_properties_add_path",
        add(lua, |m| PropKind::Path {
            filter: m
                .get(1)
                .and_then(|v| v.as_string())
                .map(|s| s.to_string_lossy())
                .unwrap_or_default(),
        })?,
    )?;
    o.set(
        "obs_properties_add_button",
        lua.create_function(
            |lua, (p, name, desc, f): (mlua::UserDataRef<Props>, String, String, Function)| {
                let k = lua.create_registry_value(f)?;
                let mut d = p.0.borrow_mut();
                d.props.push(Prop {
                    name: name.clone(),
                    desc,
                    kind: PropKind::Button,
                });
                d.buttons.push((name, k));
                Ok(PropRef(p.0.clone(), d.props.len() - 1))
            },
        )?,
    )?;
    let list_add = lua.create_function(
        |_, (p, label, val): (mlua::UserDataRef<PropRef>, String, LValue)| {
            let v = match &val {
                LValue::String(s) => s.to_string_lossy(),
                LValue::Integer(i) => i.to_string(),
                LValue::Number(f) => f.to_string(),
                _ => String::new(),
            };
            if let Some(Prop {
                kind: PropKind::List { items, .. },
                ..
            }) = p.0.borrow_mut().props.get_mut(p.1)
            {
                items.push((label, v));
            }
            Ok(())
        },
    )?;
    o.set("obs_property_list_add_string", list_add.clone())?;
    o.set("obs_property_list_add_int", list_add.clone())?;
    o.set("obs_property_list_add_float", list_add)?;
    o.set(
        "obs_property_list_clear",
        lua.create_function(|_, p: mlua::UserDataRef<PropRef>| {
            if let Some(Prop {
                kind: PropKind::List { items, .. },
                ..
            }) = p.0.borrow_mut().props.get_mut(p.1)
            {
                items.clear();
            }
            Ok(())
        })?,
    )?;
    o.set(
        "obs_property_set_long_description",
        lua.create_function(|_, _: MultiValue| Ok(()))?,
    )?;
    o.set(
        "obs_property_set_modified_callback",
        lua.create_function(|_, _: MultiValue| Ok(()))?,
    )?;

    g.set("obslua", o)?;
    // LuaJIT / 5.1 compatibility used by many OBS scripts
    lua.load("unpack = unpack or table.unpack; loadstring = loadstring or load")
        .exec()?;
    // print -> script log
    g.set(
        "print",
        lua.create_function(|lua, args: MultiValue| {
            let s: Vec<String> = args
                .iter()
                .map(|v| v.to_string().unwrap_or_else(|_| format!("{v:?}")))
                .collect();
            ctx(lua).log.borrow_mut().push(s.join("\t"));
            Ok(())
        })?,
    )?;
    Ok(())
}

impl Script {
    /// Load a script file (obs_script_create): runs the chunk, then
    /// script_defaults, script_update and script_load with `settings`.
    pub fn load(path: &str, settings: Map<String, Value>, host: Rc<dyn FrontendHost>) -> Script {
        let code = std::fs::read_to_string(path).unwrap_or_default();
        Self::from_source(path, &code, settings, host)
    }

    pub fn from_source(
        path: &str,
        code: &str,
        settings: Map<String, Value>,
        host: Rc<dyn FrontendHost>,
    ) -> Script {
        // like obs-scripting-lua: luaL_openlibs (incl. ffi / jit) on LuaJIT
        let lua = unsafe { Lua::unsafe_new_with(mlua::StdLib::ALL, mlua::LuaOptions::default()) };
        lua.set_app_data(Ctx {
            host,
            timers: RefCell::new(Vec::new()),
            events: RefCell::new(Vec::new()),
            log: RefCell::new(Vec::new()),
        });
        let mut s = Script {
            path: path.to_string(),
            lua,
            settings,
            description: String::new(),
            error: None,
        };
        let r = (|| -> mlua::Result<()> {
            install_api(&s.lua)?;
            // script_path() like obs-scripting-lua
            let dir = std::path::Path::new(path)
                .parent()
                .map(|p| format!("{}/", p.display()))
                .unwrap_or_default();
            s.lua.globals().set(
                "script_path",
                s.lua.create_function(move |_, ()| Ok(dir.clone()))?,
            )?;
            s.lua.load(code).set_name(path).exec()?;
            if let Ok(f) = s.lua.globals().get::<Function>("script_description") {
                s.description = f.call::<String>(()).unwrap_or_default();
            }
            let data = Data(Rc::new(RefCell::new(s.settings.clone())));
            for f in ["script_defaults", "script_update", "script_load"] {
                if let Ok(func) = s.lua.globals().get::<Function>(f) {
                    func.call::<()>(data.clone())?;
                }
            }
            s.settings = data.0.borrow().clone();
            Ok(())
        })();
        if let Err(e) = r {
            s.error = Some(e.to_string());
        }
        s
    }

    /// script_properties(): property list (buttons keep their callbacks).
    pub fn properties(&self) -> Vec<Prop> {
        self.lua
            .globals()
            .get::<Function>("script_properties")
            .ok()
            .and_then(|f| f.call::<mlua::AnyUserData>(()).ok())
            .and_then(|u| u.borrow::<Props>().ok().map(|p| p.0.borrow().props.clone()))
            .unwrap_or_default()
    }

    /// Settings changed in the UI: script_update(settings).
    pub fn update(&mut self, settings: Map<String, Value>) {
        self.settings = settings;
        let data = Data(Rc::new(RefCell::new(self.settings.clone())));
        if let Ok(f) = self.lua.globals().get::<Function>("script_update") {
            if let Err(e) = f.call::<()>(data.clone()) {
                self.error = Some(e.to_string());
            }
        }
        self.settings = data.0.borrow().clone();
    }

    /// Click a button property: calls its callback (props, prop).
    pub fn press_button(&mut self, name: &str) {
        let props = self
            .lua
            .globals()
            .get::<Function>("script_properties")
            .ok()
            .and_then(|f| f.call::<mlua::AnyUserData>(()).ok());
        let Some(props) = props else { return };
        let cb = props.borrow::<Props>().ok().and_then(|p| {
            let d = p.0.borrow();
            d.buttons
                .iter()
                .find(|(n, _)| n == name)
                .and_then(|(_, k)| self.lua.registry_value::<Function>(k).ok())
        });
        if let Some(f) = cb {
            if let Err(e) = f.call::<LValue>((props, LValue::Nil)) {
                self.error = Some(e.to_string());
            }
        }
    }

    /// Advance timers and call script_tick (seconds since last call).
    pub fn tick(&mut self, seconds: f64) {
        let due: Vec<Function> = {
            let c = ctx(&self.lua);
            let mut t = c.timers.borrow_mut();
            let mut due = Vec::new();
            for (k, interval, elapsed) in t.iter_mut() {
                *elapsed += seconds * 1000.0;
                if *elapsed >= *interval {
                    *elapsed -= *interval;
                    if *elapsed > *interval {
                        *elapsed = 0.0;
                    }
                    if let Ok(f) = self.lua.registry_value::<Function>(k) {
                        due.push(f);
                    }
                }
            }
            due
        };
        for f in due {
            if let Err(e) = f.call::<()>(()) {
                self.error = Some(e.to_string());
            }
        }
        if let Ok(f) = self.lua.globals().get::<Function>("script_tick") {
            if let Err(e) = f.call::<()>(seconds) {
                self.error = Some(e.to_string());
            }
        }
    }

    /// Deliver an obs_frontend_event to the script's callbacks.
    pub fn event(&mut self, ev: i64) {
        let fs: Vec<Function> = {
            let c = ctx(&self.lua);
            let v = c.events.borrow();
            v.iter()
                .filter_map(|k| self.lua.registry_value::<Function>(k).ok())
                .collect()
        };
        for f in fs {
            if let Err(e) = f.call::<()>(ev) {
                self.error = Some(e.to_string());
            }
        }
    }

    /// script_save(settings) then the settings to store.
    pub fn save(&mut self) -> Map<String, Value> {
        let data = Data(Rc::new(RefCell::new(self.settings.clone())));
        if let Ok(f) = self.lua.globals().get::<Function>("script_save") {
            let _ = f.call::<()>(data.clone());
        }
        let mut m = data.0.borrow().clone();
        m.remove("\u{1}defaults");
        m
    }

    /// script_unload()
    pub fn unload(&mut self) {
        if let Ok(f) = self.lua.globals().get::<Function>("script_unload") {
            let _ = f.call::<()>(());
        }
    }

    pub fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut *ctx(&self.lua).log.borrow_mut())
    }
}

/// Default value of a property, from the settings' defaults block.
pub fn default_of(settings: &Map<String, Value>, name: &str) -> Option<Value> {
    settings
        .get("\u{1}defaults")
        .and_then(|d| d.get(name))
        .cloned()
}

/// Scripts saved in a collection: modules["scripts-tool"] = [{path, settings}].
pub fn saved_scripts(c: &SceneCollection) -> Vec<(String, Map<String, Value>)> {
    c.extra
        .get("modules")
        .and_then(|m| m.get("scripts-tool"))
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    Some((
                        e.get("path")?.as_str()?.to_string(),
                        e.get("settings")
                            .and_then(|s| s.as_object().cloned())
                            .unwrap_or_default(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn store_scripts(c: &mut SceneCollection, scripts: &[(String, Map<String, Value>)]) {
    let m = c
        .extra
        .entry("modules")
        .or_insert_with(|| Value::Object(Map::new()));
    if !m.is_object() {
        *m = Value::Object(Map::new());
    }
    let arr: Vec<Value> = scripts
        .iter()
        .map(|(p, s)| serde_json::json!({"path": p, "settings": s}))
        .collect();
    m.as_object_mut()
        .unwrap()
        .insert("scripts-tool".into(), Value::Array(arr));
}

#[allow(dead_code)]
fn _unused(lua: &Lua, v: &Value) -> mlua::Result<LValue> {
    json_to_lua(lua, v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use std::sync::Arc;

    struct Host {
        c: Arc<Mutex<SceneCollection>>,
        log: RefCell<Vec<String>>,
    }
    impl FrontendHost for Host {
        fn collection(&self) -> parking_lot::MutexGuard<'_, SceneCollection> {
            self.c.lock()
        }
        fn output_active(&self, _: &str) -> bool {
            false
        }
        fn output_set(&self, w: &str, on: bool) {
            self.log.borrow_mut().push(format!("{w}:{on}"));
        }
        fn replay_save(&self) {}
        fn set_program_scene(&self, s: &str) {
            self.log.borrow_mut().push(format!("scene:{s}"));
            self.c.lock().current_program_scene = s.to_string();
        }
        fn studio_mode(&self) -> bool {
            false
        }
    }

    const SCRIPT: &str = r#"
obs = obslua
local count = 0
function script_description() return "test script" end
function script_properties()
  local p = obs.obs_properties_create()
  obs.obs_properties_add_text(p, "text", "Text", obs.OBS_TEXT_DEFAULT)
  local l = obs.obs_properties_add_list(p, "scene", "Scene", obs.OBS_COMBO_TYPE_LIST, obs.OBS_COMBO_FORMAT_STRING)
  for _, n in ipairs(obs.obs_frontend_get_scene_names()) do obs.obs_property_list_add_string(l, n, n) end
  obs.obs_properties_add_button(p, "go", "Go", function() 
    local s = obs.obs_get_source_by_name("Scene 2")
    obs.obs_frontend_set_current_scene(s)
    obs.obs_source_release(s)
    return true
  end)
  return p
end
function script_defaults(s) obs.obs_data_set_default_string(s, "text", "hello") end
function script_update(s)
  local src = obs.obs_get_source_by_name("Text")
  if src ~= nil then
    local d = obs.obs_data_create()
    obs.obs_data_set_string(d, "text", obs.obs_data_get_string(s, "text"))
    obs.obs_source_update(src, d)
    obs.obs_data_release(d)
  end
end
function tick() count = count + 1; if count == 2 then obs.obs_frontend_recording_start() end end
function script_load(s)
  obs.timer_add(tick, 100)
  obs.obs_frontend_add_event_callback(function(e) if e == obs.OBS_FRONTEND_EVENT_STREAMING_STARTED then print("live", unpack({1})) end end)
end
"#;

    #[test]
    fn runs_obslua_script() {
        let mut c = SceneCollection::new_default("t");
        c.add_scene("Scene 2");
        c.sources
            .push(crate::Source::new("text_gdiplus_v3", "Text"));
        let c = Arc::new(Mutex::new(c));
        let host = Rc::new(Host {
            c: c.clone(),
            log: RefCell::new(Vec::new()),
        });
        let mut s = Script::from_source("t.lua", SCRIPT, Map::new(), host.clone());
        assert_eq!(s.error, None);
        assert_eq!(s.description, "test script");
        // defaults applied through script_update
        assert_eq!(
            c.lock().source("Text").unwrap().setting_str("text"),
            Some("hello")
        );
        let props = s.properties();
        assert_eq!(props.len(), 3);
        match &props[1].kind {
            PropKind::List { items, .. } => assert!(items.iter().any(|(l, _)| l == "Scene 2")),
            k => panic!("{k:?}"),
        }
        let mut m = Map::new();
        m.insert("text".into(), "world".into());
        s.update(m);
        assert_eq!(
            c.lock().source("Text").unwrap().setting_str("text"),
            Some("world")
        );
        s.press_button("go");
        assert_eq!(c.lock().current_program_scene, "Scene 2");
        s.tick(0.1);
        s.tick(0.1);
        assert!(host.log.borrow().contains(&"recording:true".to_string()));
        s.event(events::STREAMING_STARTED);
        assert_eq!(s.take_log(), vec!["live\t1".to_string()]);
        let saved = s.save();
        assert_eq!(saved.get("text").and_then(|v| v.as_str()), Some("world"));
    }

    #[test]
    fn reports_errors() {
        let c = Arc::new(Mutex::new(SceneCollection::new_default("t")));
        let host = Rc::new(Host {
            c,
            log: RefCell::new(Vec::new()),
        });
        let s = Script::from_source("bad.lua", "this is not lua", Map::new(), host);
        assert!(s.error.is_some());
    }

    #[test]
    fn luajit_ffi_available() {
        let c = Arc::new(Mutex::new(SceneCollection::new_default("t")));
        let host = Rc::new(Host {
            c,
            log: RefCell::new(Vec::new()),
        });
        let s = Script::from_source(
            "ffi.lua",
            "local ffi = require('ffi'); ffi.cdef('int abs(int);'); assert(ffi.C.abs(-3) == 3); assert(jit.version:find('LuaJIT'))",
            Map::new(),
            host,
        );
        assert_eq!(s.error, None);
    }
}
