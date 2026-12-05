//! Python scripting (deps/obs-scripting/obs-scripting-python.c): the user's
//! Python (python3XX.dll, chosen in Tools → Scripts → Python Settings like
//! OBS) is loaded at run time, so nothing is linked at build time. The
//! `obspython` module is a Python compatibility layer (python/obspython.py)
//! whose OBS calls come back through one native function `_obsr_call`.

use crate::scripting::{FrontendHost, Prop, PropKind};
use libloading::Library;
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void, CString};
use std::path::{Path, PathBuf};
use std::rc::Rc;

type Obj = *mut c_void;

const SHIM: &str = include_str!("python/obspython.py");
const PY_FILE_INPUT: c_int = 257;
const PY_EVAL_INPUT: c_int = 258;
const METH_VARARGS: c_int = 1;

#[repr(C)]
struct MethodDef {
    name: *const c_char,
    meth: unsafe extern "C" fn(Obj, Obj) -> Obj,
    flags: c_int,
    doc: *const c_char,
}
unsafe impl Sync for MethodDef {}

struct Api {
    _lib: &'static Library,
    run: unsafe extern "C" fn(*const c_char, c_int, Obj, Obj, *mut c_void) -> Obj,
    add_module: unsafe extern "C" fn(*const c_char) -> Obj,
    module_dict: unsafe extern "C" fn(Obj) -> Obj,
    dict_get: unsafe extern "C" fn(Obj, *const c_char) -> Obj,
    dict_set: unsafe extern "C" fn(Obj, *const c_char, Obj) -> c_int,
    as_utf8: unsafe extern "C" fn(Obj, *mut isize) -> *const c_char,
    from_utf8: unsafe extern "C" fn(*const c_char, isize) -> Obj,
    tuple_get: unsafe extern "C" fn(Obj, isize) -> Obj,
    cfunc_new: unsafe extern "C" fn(*const MethodDef, Obj, Obj) -> Obj,
    decref: unsafe extern "C" fn(Obj),
    err_print: unsafe extern "C" fn(),
    err_fetch_text: Option<unsafe extern "C" fn()>,
}

struct Runtime {
    api: Api,
    main: Obj,
    next_id: u64,
}

thread_local! {
    static RT: RefCell<Option<Rc<RefCell<Runtime>>>> = const { RefCell::new(None) };
    static HOST: RefCell<Option<Rc<dyn FrontendHost>>> = const { RefCell::new(None) };
}

static CALL_DEF: MethodDef = MethodDef {
    name: c"_obsr_call".as_ptr(),
    meth: native_call,
    flags: METH_VARARGS,
    doc: std::ptr::null(),
};

unsafe extern "C" fn native_call(_self: Obj, args: Obj) -> Obj {
    RT.with(|rt| {
        let rt = rt.borrow();
        let Some(rt) = rt.as_ref() else {
            return std::ptr::null_mut();
        };
        let rt = rt.borrow();
        let a = &rt.api;
        let get = |i| {
            let o = (a.tuple_get)(args, i);
            if o.is_null() {
                return String::new();
            }
            let mut n = 0isize;
            let p = (a.as_utf8)(o, &mut n);
            if p.is_null() {
                return String::new();
            }
            String::from_utf8_lossy(std::slice::from_raw_parts(p as *const u8, n as usize))
                .into_owned()
        };
        let name = get(0);
        let args: Vec<Value> = serde_json::from_str(&get(1)).unwrap_or_default();
        let out = HOST.with(|h| match h.borrow().as_ref() {
            Some(h) => crate::scripting_api::dispatch(&**h, &name, &args),
            None => Value::Null,
        });
        let s = out.to_string();
        (a.from_utf8)(s.as_ptr() as _, s.len() as isize)
    })
}

/// python3XX shared library inside a Python install folder (OBS'
/// "Python install path"); also accepts the library file itself.
pub fn find_library(dir: &Path) -> Option<PathBuf> {
    if dir.is_file() {
        let n = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();
        if n != "python3.dll" {
            return Some(dir.to_path_buf());
        }
        return find_library(dir.parent()?);
    }
    let rd = std::fs::read_dir(dir).ok()?;
    let mut v: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase();
            (n.starts_with("python3") && n.ends_with(".dll") && n != "python3.dll")
                || (n.starts_with("libpython3") && n.contains(".so"))
        })
        .collect();
    v.sort();
    v.pop()
}

impl Runtime {
    unsafe fn load(lib_path: &Path) -> Result<Runtime, String> {
        if let Some(home) = lib_path.parent() {
            if cfg!(windows) && std::env::var_os("PYTHONHOME").is_none() {
                std::env::set_var("PYTHONHOME", home);
            }
        }
        // never unloaded: Python keeps thread-exit hooks inside the library
        let lib: &'static Library =
            Box::leak(Box::new(Library::new(lib_path).map_err(|e| e.to_string())?));
        macro_rules! sym {
            ($n:literal) => {
                *lib.get(concat!($n, "\0").as_bytes())
                    .map_err(|e| format!("{}: {e}", $n))?
            };
        }
        let init: unsafe extern "C" fn(c_int) = sym!("Py_InitializeEx");
        let is_init: unsafe extern "C" fn() -> c_int = sym!("Py_IsInitialized");
        let api = Api {
            run: sym!("PyRun_StringFlags"),
            add_module: sym!("PyImport_AddModule"),
            module_dict: sym!("PyModule_GetDict"),
            dict_get: sym!("PyDict_GetItemString"),
            dict_set: sym!("PyDict_SetItemString"),
            as_utf8: sym!("PyUnicode_AsUTF8AndSize"),
            from_utf8: sym!("PyUnicode_FromStringAndSize"),
            tuple_get: sym!("PyTuple_GetItem"),
            cfunc_new: sym!("PyCFunction_NewEx"),
            decref: sym!("Py_DecRef"),
            err_print: sym!("PyErr_Print"),
            err_fetch_text: None,
            _lib: lib,
        };
        if is_init() == 0 {
            init(0);
        }
        let main = (api.module_dict)((api.add_module)(c"__main__".as_ptr()));
        let rt = Runtime {
            api,
            main,
            next_id: 1,
        };
        rt.exec(
            "import types as _t, sys as _s\nobspython = _t.ModuleType('obspython')\n_s.modules['obspython'] = obspython\n",
            rt.main,
        )?;
        let m = (rt.api.dict_get)(rt.main, c"obspython".as_ptr());
        let md = (rt.api.module_dict)(m);
        let f = (rt.api.cfunc_new)(&CALL_DEF, std::ptr::null_mut(), std::ptr::null_mut());
        (rt.api.dict_set)(md, c"_obsr_call".as_ptr(), f);
        (rt.api.decref)(f);
        rt.exec(SHIM, md)?;
        Ok(rt)
    }

    unsafe fn exec(&self, code: &str, dict: Obj) -> Result<(), String> {
        let c = CString::new(code).map_err(|e| e.to_string())?;
        let r = (self.api.run)(c.as_ptr(), PY_FILE_INPUT, dict, dict, std::ptr::null_mut());
        if r.is_null() {
            (self.api.err_print)();
            return Err("Python error (see log)".into());
        }
        (self.api.decref)(r);
        Ok(())
    }

    /// obspython.rpc({"f": f, "a": args}) -> JSON
    unsafe fn rpc(&self, f: &str, a: Value) -> Result<Value, String> {
        let cmd = json!({"f": f, "a": a}).to_string();
        let expr = format!("obspython.rpc({})", serde_json::to_string(&cmd).unwrap());
        let c = CString::new(expr).map_err(|e| e.to_string())?;
        let r = (self.api.run)(
            c.as_ptr(),
            PY_EVAL_INPUT,
            self.main,
            self.main,
            std::ptr::null_mut(),
        );
        if r.is_null() {
            (self.api.err_print)();
            return Err(format!("obspython.{f} failed"));
        }
        let mut n = 0isize;
        let p = (self.api.as_utf8)(r, &mut n);
        let out = if p.is_null() {
            Value::Null
        } else {
            serde_json::from_slice(std::slice::from_raw_parts(p as *const u8, n as usize))
                .unwrap_or(Value::Null)
        };
        (self.api.decref)(r);
        let _ = self.api.err_fetch_text;
        Ok(out)
    }
}

fn runtime(lib: Option<&Path>) -> Result<Rc<RefCell<Runtime>>, String> {
    RT.with(|rt| {
        if let Some(r) = rt.borrow().as_ref() {
            return Ok(r.clone());
        }
        let lib = lib.ok_or("Python のパスが設定されていません")?;
        let r = Rc::new(RefCell::new(unsafe { Runtime::load(lib)? }));
        *rt.borrow_mut() = Some(r.clone());
        Ok(r)
    })
}

pub fn loaded() -> bool {
    RT.with(|r| r.borrow().is_some())
}

/// One loaded .py script.
pub struct PyScript {
    pub path: String,
    id: u64,
    host: Rc<dyn FrontendHost>,
    pub settings: Map<String, Value>,
    pub description: String,
    pub error: Option<String>,
}

impl PyScript {
    fn call(&mut self, f: &str, a: Value) -> Value {
        HOST.with(|h| *h.borrow_mut() = Some(self.host.clone()));
        let r = match runtime(None) {
            Ok(rt) => {
                let rt = rt.borrow();
                unsafe { rt.rpc(f, a) }
            }
            Err(e) => Err(e),
        };
        HOST.with(|h| *h.borrow_mut() = None);
        match r {
            Ok(v) => v,
            Err(e) => {
                self.error = Some(e);
                Value::Null
            }
        }
    }

    fn note_err(&mut self, v: &Value) {
        if let Some(e) = v.as_str() {
            self.error = Some(e.to_string());
        }
    }

    /// `python_lib`: python3XX library (needed for the first script).
    pub fn load(
        path: &str,
        settings: Map<String, Value>,
        host: Rc<dyn FrontendHost>,
        python_lib: Option<&Path>,
    ) -> PyScript {
        let mut s = PyScript {
            path: path.to_string(),
            id: 0,
            host,
            settings: settings.clone(),
            description: String::new(),
            error: None,
        };
        let rt = match runtime(python_lib) {
            Ok(r) => r,
            Err(e) => {
                s.error = Some(e);
                return s;
            }
        };
        s.id = {
            let mut r = rt.borrow_mut();
            r.next_id += 1;
            r.next_id
        };
        let r = s.call("load", json!([s.id, path, settings]));
        s.description = r
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if let Some(e) = r.get("error").and_then(|v| v.as_str()) {
            s.error = Some(e.to_string());
        }
        let st = s.call("settings", json!([s.id]));
        if let Some(o) = st.as_object() {
            s.settings = o.clone();
        }
        s
    }

    pub fn properties(&mut self) -> Vec<Prop> {
        let v = self.call("properties", json!([self.id]));
        v.as_array()
            .map(|a| a.iter().filter_map(prop_from_json).collect())
            .unwrap_or_default()
    }

    pub fn update(&mut self, settings: Map<String, Value>) {
        let r = self.call("update", json!([self.id, settings]));
        if let Some(o) = r.get("settings").and_then(|v| v.as_object()) {
            self.settings = o.clone();
        }
        if let Some(e) = r.get("error").and_then(|v| v.as_str()) {
            self.error = Some(e.to_string());
        }
    }

    pub fn press_button(&mut self, name: &str) {
        let r = self.call("button", json!([self.id, name]));
        self.note_err(&r);
    }

    pub fn tick(&mut self, dt: f64) {
        let r = self.call("tick", json!([self.id, dt]));
        self.note_err(&r);
    }

    pub fn event(&mut self, ev: i64) {
        let r = self.call("event", json!([self.id, ev]));
        self.note_err(&r);
    }

    pub fn hotkey(&mut self, name: &str, pressed: bool) {
        let r = self.call("hotkey", json!([self.id, name, pressed]));
        self.note_err(&r);
    }

    pub fn save(&mut self) -> Map<String, Value> {
        self.call("save", json!([self.id]))
            .as_object()
            .cloned()
            .unwrap_or_default()
    }

    pub fn unload(&mut self) {
        self.call("unload", json!([self.id]));
    }

    pub fn source_types(&mut self) -> Vec<(String, String, i64)> {
        self.call("src_types", json!([self.id]))
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|e| {
                        Some((
                            e[0].as_str()?.to_string(),
                            e[1].as_str().unwrap_or("").to_string(),
                            e[2].as_i64().unwrap_or(0),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    pub fn source_instances(&mut self) -> Vec<String> {
        self.call("src_names", json!([self.id]))
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default()
    }
    pub fn source_defaults(&mut self, id: &str) -> Map<String, Value> {
        self.call("src_defaults", json!([id])).as_object().cloned().unwrap_or_default()
    }
    pub fn source_create(&mut self, id: &str, name: &str, settings: &Map<String, Value>) {
        let r = self.call("src_create", json!([id, name, settings]));
        self.note_err(&r);
    }
    pub fn source_update(&mut self, name: &str, settings: &Map<String, Value>) {
        let r = self.call("src_update", json!([name, settings]));
        self.note_err(&r);
    }
    pub fn source_destroy(&mut self, name: &str) {
        let r = self.call("src_destroy", json!([name]));
        self.note_err(&r);
    }
    pub fn source_tick(&mut self, name: &str, secs: f64) {
        let r = self.call("src_tick", json!([name, secs]));
        self.note_err(&r);
    }
    pub fn source_properties(&mut self, name: &str) -> Vec<Prop> {
        self.call("src_props", json!([name]))
            .as_array()
            .map(|a| a.iter().filter_map(prop_from_json).collect())
            .unwrap_or_default()
    }
    pub fn source_render(&mut self, name: &str) -> Option<(u32, u32, Vec<Value>)> {
        let v = self.call("src_render", json!([name]));
        if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
            self.error = Some(e.to_string());
        }
        Some((
            v.get("w")?.as_f64()? as u32,
            v.get("h")?.as_f64()? as u32,
            v.get("ops")?.as_array()?.clone(),
        ))
    }

    pub fn take_log(&mut self) -> Vec<String> {
        self.call("take_log", json!([self.id]))
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn prop_from_json(v: &Value) -> Option<Prop> {
    let g = |k: &str| v.get(k);
    let f = |k: &str, d: f64| g(k).and_then(|x| x.as_f64()).unwrap_or(d);
    let b = |k: &str| g(k).and_then(|x| x.as_bool()).unwrap_or(false);
    let kind = match g("kind")?.as_str()? {
        "text" => PropKind::Text {
            multiline: b("multiline"),
            password: b("password"),
        },
        "int" => PropKind::Int {
            min: f("min", 0.0) as i64,
            max: f("max", 100.0) as i64,
            step: f("step", 1.0) as i64,
            slider: b("slider"),
        },
        "float" => PropKind::Float {
            min: f("min", 0.0),
            max: f("max", 100.0),
            step: f("step", 0.1),
            slider: b("slider"),
        },
        "bool" => PropKind::Bool,
        "color" => PropKind::Color,
        "button" => PropKind::Button,
        "path" => PropKind::Path {
            filter: g("filter")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
        },
        "list" => PropKind::List {
            editable: b("editable"),
            items: g("items")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|p| {
                            Some((
                                p.get(0)?.as_str()?.to_string(),
                                p.get(1)?.as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default(),
        },
        _ => return None,
    };
    Some(Prop {
        name: g("name")?.as_str()?.to_string(),
        desc: g("desc")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use std::sync::Arc;

    struct Host(Arc<Mutex<crate::SceneCollection>>, RefCell<Vec<String>>);
    impl FrontendHost for Host {
        fn collection(&self) -> parking_lot::MutexGuard<'_, crate::SceneCollection> {
            self.0.lock()
        }
        fn output_active(&self, _: &str) -> bool {
            false
        }
        fn output_set(&self, w: &str, on: bool) {
            self.1.borrow_mut().push(format!("{w}:{on}"));
        }
        fn replay_save(&self) {}
        fn set_program_scene(&self, s: &str) {
            self.0.lock().current_program_scene = s.into();
        }
        fn studio_mode(&self) -> bool {
            false
        }
    }

    const SCRIPT: &str = r#"
import obspython as obs
count = 0
def script_description(): return "py test"
def script_properties():
    p = obs.obs_properties_create()
    obs.obs_properties_add_text(p, "text", "Text", obs.OBS_TEXT_DEFAULT)
    l = obs.obs_properties_add_list(p, "scene", "Scene", obs.OBS_COMBO_TYPE_LIST, obs.OBS_COMBO_FORMAT_STRING)
    for n in obs.obs_frontend_get_scene_names(): obs.obs_property_list_add_string(l, n, n)
    def go(props, prop):
        obs.obs_frontend_set_current_scene(obs.obs_get_source_by_name("Scene 2"))
        return True
    obs.obs_properties_add_button(p, "go", "Go", go)
    return p
def script_defaults(s): obs.obs_data_set_default_string(s, "text", "hello")
def script_update(s):
    src = obs.obs_get_source_by_name("Text")
    if src is not None:
        d = obs.obs_data_create()
        obs.obs_data_set_string(d, "text", obs.obs_data_get_string(s, "text"))
        obs.obs_source_update(src, d)
def tick():
    global count
    count += 1
    if count == 2: obs.obs_frontend_recording_start()
def script_load(s):
    obs.timer_add(tick, 100)
    obs.obs_frontend_add_event_callback(lambda e: print("live") if e == obs.OBS_FRONTEND_EVENT_STREAMING_STARTED else None)
    src = obs.obs_source_create("color_source_v3", "Col", None, None)
    obs.obs_source_filter_add(src, obs.obs_source_create_private("color_filter", "CF", None))
    sc = obs.obs_scene_from_source(obs.obs_frontend_get_current_scene())
    it = obs.obs_scene_add(sc, src)
    obs.obs_sceneitem_set_alignment(it, obs.OBS_ALIGN_LEFT | obs.OBS_ALIGN_TOP)
    assert obs.obs_sceneitem_get_alignment(it) == 5
    assert obs.obs_source_get_name(obs.obs_source_get_filter_by_name(src, "CF")) == "CF"
    obs.obs_hotkey_register_frontend("py.hk", "Py hotkey", lambda p: print("hk %s" % p))
"#;

    fn lib() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("OBSR_PYTHON_LIB") {
            return find_library(std::path::Path::new(&p));
        }
        [
            "/usr/lib/x86_64-linux-gnu/libpython3.13.so.1.0",
            "/usr/lib/x86_64-linux-gnu/libpython3.12.so.1.0",
            "/usr/lib/x86_64-linux-gnu/libpython3.11.so.1.0",
        ]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
    }

    #[test]
    fn runs_obspython_script() {
        let Some(lib) = lib() else { return };
        let dir = std::env::temp_dir().join(format!("obsr_py_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.py");
        std::fs::write(&path, SCRIPT).unwrap();
        let mut c = crate::SceneCollection::new_default("t");
        c.add_scene("Scene 2");
        c.sources
            .push(crate::Source::new("text_gdiplus_v3", "Text"));
        let c = Arc::new(Mutex::new(c));
        let host = Rc::new(Host(c.clone(), RefCell::new(Vec::new())));
        let mut s = PyScript::load(path.to_str().unwrap(), Map::new(), host.clone(), Some(&lib));
        assert_eq!(s.error, None);
        assert_eq!(s.description, "py test");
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
        s.take_log();
        s.hotkey("py.hk", true);
        assert_eq!(s.take_log(), vec!["hk True".to_string()]);
        assert_eq!(c.lock().source("Col").unwrap().filters.len(), 1);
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
        assert!(host.1.borrow().contains(&"recording:true".to_string()));
        s.event(crate::scripting::events::STREAMING_STARTED);
        assert_eq!(s.take_log(), vec!["live".to_string()]);
        assert_eq!(s.save().get("text").and_then(|v| v.as_str()), Some("world"));
        s.unload();
        let mut bad = {
            std::fs::write(dir.join("bad.py"), "this is not python").unwrap();
            PyScript::load(dir.join("bad.py").to_str().unwrap(), Map::new(), host, None)
        };
        assert!(bad.error.is_some());
        bad.unload();
        // obs_register_source
        std::fs::write(
            dir.join("src.py"),
            r#"
import obspython as obs
info = obs.obs_source_info()
info.id = "py_box"
info.type = obs.OBS_SOURCE_TYPE_INPUT
info.get_name = lambda t: "PyBox"
def create(settings, source): return {"w": obs.obs_data_get_int(settings, "w")}
info.create = create
info.get_defaults = lambda s: obs.obs_data_set_default_int(s, "w", 3)
info.get_width = lambda d: d["w"]
info.get_height = lambda d: 1
def render(d, effect):
    solid = obs.obs_get_base_effect(obs.OBS_EFFECT_SOLID)
    obs.gs_effect_set_color(obs.gs_effect_get_param_by_name(solid, "color"), 0xff0000ff)
    while obs.gs_effect_loop(solid, "Solid"):
        obs.gs_draw_sprite(None, 0, 1, 1)
info.video_render = render
obs.obs_register_source(info)
"#,
        )
        .unwrap();
        let c2 = Arc::new(Mutex::new(crate::SceneCollection::new_default("t")));
        let h2 = Rc::new(Host(c2, RefCell::new(Vec::new())));
        let mut ps = PyScript::load(dir.join("src.py").to_str().unwrap(), Map::new(), h2, None);
        assert_eq!(ps.error, None);
        assert_eq!(ps.source_types(), vec![("py_box".into(), "PyBox".into(), 0)]);
        assert_eq!(ps.source_defaults("py_box")["w"], 3);
        ps.source_create("py_box", "P1", &Map::new());
        let (w, h, ops) = ps.source_render("P1").unwrap();
        assert_eq!((w, h, ops.len()), (3, 1, 1), "{:?}", ps.error);
        let px = crate::script_gfx::rasterize(w, h, &ops, &Default::default());
        assert_eq!(&px[0..4], &[255, 0, 0, 255]);
        assert_eq!(ps.source_instances(), vec!["P1".to_string()]);
        ps.source_destroy("P1");
        ps.unload();
    }
}
