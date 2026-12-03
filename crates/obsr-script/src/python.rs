//! Python scripts: the script runs in the user's own Python (OBS asks for the
//! Python install path too) inside `obspython.py`, which provides the
//! `obspython` module and talks to us with JSON lines. Calls into the
//! application (sources, scenes, frontend) are answered from [`Host`] on the
//! UI thread; the UI thread never waits for Python.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::{Host, Output, Prop, PropKind, EVENTS, LOG_INFO, LOG_WARNING};

const SHIM: &str = include_str!("obspython.py");

pub struct PyScript {
    pub path: PathBuf,
    pub name: String,
    pub description: String,
    pub props: Vec<Prop>,
    pub error: Option<String>,
    values: Map<String, Value>,
    merged: Map<String, Value>,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    rx: Receiver<Value>,
    host: Rc<dyn Host>,
    last_tick: Option<Instant>,
}

fn shim_path() -> std::io::Result<PathBuf> {
    let dir = std::env::temp_dir().join("obs-rust-python");
    std::fs::create_dir_all(&dir)?;
    let p = dir.join("obspython_shim.py");
    let ext = serde_json::to_string(crate::EXT_API).unwrap_or_else(|_| "[]".into());
    let shim = SHIM.replace("_EXT = []", &format!("_EXT = json.loads({ext:?})"));
    if std::fs::read_to_string(&p).ok().as_deref() != Some(shim.as_str()) {
        std::fs::write(&p, shim)?;
    }
    Ok(p)
}

/// python.exe of an install folder (OBS' "Python インストールパス"), or
/// `python` from PATH.
pub fn python_exe(install: &str) -> PathBuf {
    if !install.is_empty() {
        let d = Path::new(install);
        for n in ["python.exe", "python3", "python"] {
            if d.join(n).exists() {
                return d.join(n);
            }
        }
        if d.is_file() {
            return d.to_path_buf();
        }
    }
    PathBuf::from(if cfg!(windows) { "python" } else { "python3" })
}

impl PyScript {
    pub fn load(
        path: &Path,
        saved: Map<String, Value>,
        host: Rc<dyn Host>,
        python: &Path,
    ) -> PyScript {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (tx, rx) = mpsc::channel();
        let mut s = PyScript {
            path: path.to_path_buf(),
            name,
            description: String::new(),
            props: Vec::new(),
            error: None,
            values: saved.clone(),
            merged: saved.clone(),
            child: None,
            stdin: None,
            rx,
            host,
            last_tick: None,
        };
        let started = (|| -> std::io::Result<()> {
            let shim = shim_path()?;
            let mut cmd = Command::new(python);
            cmd.arg("-u")
                .arg(&shim)
                .arg(path)
                .arg(Value::Object(saved).to_string())
                .env(
                    "OBSR_EVENTS",
                    serde_json::to_string(&EVENTS.to_vec()).unwrap_or_default(),
                )
                .env("PYTHONIOENCODING", "utf-8")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let mut child = cmd.spawn()?;
            let out = child.stdout.take().unwrap();
            let err = child.stderr.take().unwrap();
            let tx2 = tx.clone();
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                    if let Ok(v) = serde_json::from_str::<Value>(&line) {
                        if tx2.send(v).is_err() {
                            break;
                        }
                    }
                }
                let _ = tx2.send(json!({"t": "exit"}));
            });
            // print() and Python errors on stderr → script log
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                    if tx
                        .send(json!({"t": "log", "level": LOG_INFO, "msg": line}))
                        .is_err()
                    {
                        break;
                    }
                }
            });
            s.stdin = child.stdin.take();
            s.child = Some(child);
            Ok(())
        })();
        if let Err(e) = started {
            let msg = format!("Python を起動できません（{}）: {e}", python.display());
            s.host.log(LOG_WARNING, &s.name, &msg);
            s.error = Some(msg);
            return s;
        }
        // wait (briefly) for the script to load so the panel has its content
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            match s.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(v) => {
                    let ready = v.get("t").and_then(|t| t.as_str()) == Some("ready");
                    let fail =
                        matches!(v.get("t").and_then(|t| t.as_str()), Some("error" | "exit"));
                    s.handle(v);
                    if ready || fail {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
        }
        s
    }

    fn send(&mut self, v: Value) {
        if let Some(w) = &mut self.stdin {
            if writeln!(w, "{v}").and_then(|_| w.flush()).is_err() {
                self.stdin = None;
            }
        }
    }

    fn handle(&mut self, v: Value) {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        match v.get("t").and_then(|t| t.as_str()).unwrap_or("") {
            "log" => {
                let lv = v.get("level").and_then(|x| x.as_i64()).unwrap_or(LOG_INFO);
                self.host.log(lv, &self.name, &s("msg"));
            }
            "error" => {
                let m = s("msg");
                self.host.log(LOG_WARNING, &self.name, &m);
                self.error = Some(m);
            }
            "exit" => {
                if self.error.is_none() && self.child.is_some() {
                    self.error = Some("Python スクリプトが終了しました".into());
                }
                self.stdin = None;
            }
            "description" => self.description = s("v"),
            "settings" => {
                if let Some(o) = v.get("values").and_then(|x| x.as_object()) {
                    self.values = o.clone();
                }
                if let Some(o) = v.get("merged").and_then(|x| x.as_object()) {
                    self.merged = o.clone();
                }
            }
            "props" => {
                self.props = v
                    .get("props")
                    .and_then(|p| p.as_array())
                    .map(|a| a.iter().filter_map(prop_from_json).collect())
                    .unwrap_or_default();
            }
            "rpc" => {
                let id = v.get("id").cloned().unwrap_or(Value::Null);
                let r = self.rpc(
                    &s("m"),
                    v.get("a")
                        .and_then(|a| a.as_array())
                        .cloned()
                        .unwrap_or_default(),
                );
                self.send(json!({"t": "resp", "id": id, "r": r}));
            }
            _ => {}
        }
    }

    fn rpc(&self, m: &str, a: Vec<Value>) -> Value {
        let h = &self.host;
        let st = |i: usize| a.get(i).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let b = |i: usize| a.get(i).and_then(|v| v.as_bool()).unwrap_or(false);
        let out = |o: &str| match o {
            "streaming" => Output::Streaming,
            "recording" => Output::Recording,
            "replay_buffer" => Output::ReplayBuffer,
            _ => Output::VirtualCam,
        };
        match m {
            "source_id" => h.source_id(&st(0)).map(Value::from).unwrap_or(Value::Null),
            "source_settings" => h.source_settings(&st(0)),
            "update_source" => {
                if let Some(o) = a.get(1).and_then(|v| v.as_object()) {
                    h.update_source(&st(0), o);
                }
                Value::Null
            }
            "source_muted" => h.source_muted(&st(0)).into(),
            "set_source_muted" => {
                h.set_source_muted(&st(0), b(1));
                Value::Null
            }
            "source_volume" => h.source_volume(&st(0)).into(),
            "set_source_volume" => {
                h.set_source_volume(&st(0), a.get(1).and_then(|v| v.as_f64()).unwrap_or(1.0));
                Value::Null
            }
            "sources" => h
                .sources()
                .into_iter()
                .map(|s| s.0)
                .collect::<Vec<_>>()
                .into(),
            "scene_items" => h
                .scene_items(&st(0))
                .into_iter()
                .map(|(id, s, v)| json!([id, s, v]))
                .collect::<Vec<_>>()
                .into(),
            "set_item_visible" => {
                h.set_item_visible(&st(0), a.get(1).and_then(|v| v.as_i64()).unwrap_or(0), b(2));
                Value::Null
            }
            "scene_names" => h.scene_names().into(),
            "current_scene" => h.current_scene().into(),
            "set_current_scene" => {
                h.set_current_scene(&st(0));
                Value::Null
            }
            "preview_scene" => h.preview_scene().into(),
            "set_preview_scene" => {
                h.set_preview_scene(&st(0));
                Value::Null
            }
            "studio_mode" => h.studio_mode().into(),
            "set_studio_mode" => {
                h.set_studio_mode(b(0));
                Value::Null
            }
            "output" => {
                h.output_control(out(&st(0)), b(1));
                Value::Null
            }
            "output_active" => h.output_active(out(&st(0))).into(),
            "save_replay" => {
                h.save_replay();
                Value::Null
            }
            "pause" => {
                h.set_recording_paused(b(0));
                Value::Null
            }
            "paused" => h.recording_paused().into(),
            "ext" => {
                let f = st(0);
                let rest: Vec<Value> = a.iter().skip(1).cloned().collect();
                h.call(f.trim_start_matches("obs_"), &rest)
            }
            _ => Value::Null,
        }
    }

    /// Answer pending calls from the script (called every frame).
    pub fn pump(&mut self) {
        while let Ok(v) = self.rx.try_recv() {
            self.handle(v);
        }
    }

    pub fn tick(&mut self, dt: f64) {
        self.pump();
        // ~30 calls per second are plenty for script_tick and timers
        let now = Instant::now();
        if self
            .last_tick
            .is_none_or(|t| now - t >= Duration::from_millis(33))
        {
            self.last_tick = Some(now);
            if self.error.is_none() {
                self.send(json!({"t": "tick", "dt": dt.max(0.033)}));
            }
        }
    }

    pub fn hotkey(&mut self, name: &str, pressed: bool) {
        self.send(json!({"t": "hotkey", "name": name, "pressed": pressed}));
    }

    pub fn fire(&mut self, event: i64) {
        self.send(json!({"t": "event", "id": event}));
    }

    pub fn set_setting(&mut self, key: &str, v: Value) {
        self.values.insert(key.to_string(), v.clone());
        self.merged.insert(key.to_string(), v.clone());
        self.send(json!({"t": "set", "k": key, "v": v}));
    }

    pub fn click(&mut self, idx: usize) {
        if let Some(p) = self.props.get(idx) {
            let k = p.name.clone();
            self.send(json!({"t": "click", "k": k}));
        }
    }

    pub fn refresh_props(&mut self) {
        self.send(json!({"t": "props"}));
    }

    pub fn merged(&self) -> Map<String, Value> {
        self.merged.clone()
    }

    pub fn save(&mut self) -> Map<String, Value> {
        self.send(json!({"t": "save"}));
        self.values.clone()
    }

    pub fn unload(&mut self) {
        self.send(json!({"t": "unload"}));
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until {
            match self.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(v) => {
                    let bye = v.get("t").and_then(|t| t.as_str()) == Some("bye");
                    self.handle(v);
                    if bye {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
        }
        self.stdin = None;
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for PyScript {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn prop_from_json(v: &Value) -> Option<Prop> {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let f = |k: &str, d: f64| v.get(k).and_then(|x| x.as_f64()).unwrap_or(d);
    let i = |k: &str| v.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
    let slider = v.get("slider").and_then(|x| x.as_bool()).unwrap_or(false);
    let kind = match v.get("kind")?.as_str()? {
        "bool" => PropKind::Bool,
        "int" => PropKind::Int {
            min: f("min", 0.0),
            max: f("max", 100.0),
            step: f("step", 1.0),
            slider,
        },
        "float" => PropKind::Float {
            min: f("min", 0.0),
            max: f("max", 1.0),
            step: f("step", 0.01),
            slider,
        },
        "text" => PropKind::Text(i("type")),
        "path" => PropKind::Path {
            ptype: i("type"),
            filter: s("filter"),
            default: s("default"),
        },
        "list" => PropKind::List {
            ctype: i("ctype"),
            format: i("format"),
            items: v
                .get("items")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|it| {
                            let it = it.as_array()?;
                            Some((
                                it.first()?.as_str()?.to_string(),
                                it.get(1).cloned().unwrap_or(Value::Null),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default(),
        },
        "color" => PropKind::Color,
        "font" => PropKind::Font,
        "button" => PropKind::Button,
        "editable_list" => PropKind::EditableList,
        _ => PropKind::Group,
    };
    Some(Prop {
        name: s("name"),
        desc: s("desc"),
        long_desc: s("long"),
        kind,
        visible: v.get("visible").and_then(|x| x.as_bool()).unwrap_or(true),
        enabled: v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true),
        callback: None,
        modified: None,
    })
}
