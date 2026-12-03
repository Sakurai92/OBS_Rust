# obspython compatibility layer for obs-rust (port of the subset of
# deps/obs-scripting obspython that scripts use most). Objects are plain
# Python objects; calls that touch OBS go through _obsr_call(name, json).
import json as _json
import sys as _sys
import traceback as _tb
import types as _types

def _call(name, *args):
    return _json.loads(_obsr_call(name, _json.dumps(list(args))))

LOG_ERROR, LOG_WARNING, LOG_INFO, LOG_DEBUG = 100, 200, 300, 400
OBS_TEXT_DEFAULT, OBS_TEXT_PASSWORD, OBS_TEXT_MULTILINE = 0, 1, 2
OBS_COMBO_TYPE_EDITABLE, OBS_COMBO_TYPE_LIST = 1, 2
OBS_COMBO_FORMAT_INT, OBS_COMBO_FORMAT_FLOAT, OBS_COMBO_FORMAT_STRING = 1, 2, 3
OBS_PATH_FILE, OBS_PATH_FILE_SAVE, OBS_PATH_DIRECTORY = 0, 1, 2
_EVENTS = ["STREAMING_STARTING", "STREAMING_STARTED", "STREAMING_STOPPING", "STREAMING_STOPPED",
    "RECORDING_STARTING", "RECORDING_STARTED", "RECORDING_STOPPING", "RECORDING_STOPPED",
    "SCENE_CHANGED", "SCENE_LIST_CHANGED", "TRANSITION_CHANGED", "TRANSITION_STOPPED",
    "TRANSITION_LIST_CHANGED", "SCENE_COLLECTION_CHANGED", "SCENE_COLLECTION_LIST_CHANGED",
    "PROFILE_CHANGED", "PROFILE_LIST_CHANGED", "EXIT", "REPLAY_BUFFER_STARTING",
    "REPLAY_BUFFER_STARTED", "REPLAY_BUFFER_STOPPING", "REPLAY_BUFFER_STOPPED",
    "STUDIO_MODE_ENABLED", "STUDIO_MODE_DISABLED", "PREVIEW_SCENE_CHANGED",
    "SCENE_COLLECTION_CLEANUP", "FINISHED_LOADING", "RECORDING_PAUSED", "RECORDING_UNPAUSED",
    "TRANSITION_DURATION_CHANGED", "REPLAY_BUFFER_SAVED"]
for _i, _n in enumerate(_EVENTS):
    globals()["OBS_FRONTEND_EVENT_" + _n] = _i

# ------------------------------------------------------------------ data
class _Data:
    def __init__(self, d=None):
        self.d = dict(d or {})
        self.defaults = {}
    def get(self, k, default):
        if k in self.d:
            return self.d[k]
        return self.defaults.get(k, default)

class _Array:
    def __init__(self, items):
        self.items = items

def obs_data_create(): return _Data()
def obs_data_create_from_json(s):
    try: return _Data(_json.loads(s))
    except Exception: return _Data()
def obs_data_get_json(d): return _json.dumps(d.d)
def obs_data_release(d): pass
def obs_data_set_string(d, k, v): d.d[k] = str(v)
def obs_data_set_int(d, k, v): d.d[k] = int(v)
def obs_data_set_double(d, k, v): d.d[k] = float(v)
def obs_data_set_bool(d, k, v): d.d[k] = bool(v)
def obs_data_set_default_string(d, k, v): d.defaults[k] = str(v)
def obs_data_set_default_int(d, k, v): d.defaults[k] = int(v)
def obs_data_set_default_double(d, k, v): d.defaults[k] = float(v)
def obs_data_set_default_bool(d, k, v): d.defaults[k] = bool(v)
def obs_data_get_string(d, k): return str(d.get(k, ""))
def obs_data_get_int(d, k): return int(d.get(k, 0) or 0)
def obs_data_get_double(d, k): return float(d.get(k, 0.0) or 0.0)
def obs_data_get_bool(d, k): return bool(d.get(k, False))
def obs_data_get_array(d, k): return _Array([_Data(x) for x in d.get(k, []) or []])
def obs_data_array_count(a): return len(a.items)
def obs_data_array_item(a, i): return a.items[i]
def obs_data_array_release(a): pass
def obs_data_erase(d, k): d.d.pop(k, None)
def obs_data_set_obj(d, k, o): d.d[k] = o.d
def obs_data_get_obj(d, k): return _Data(d.get(k, {}) or {})

# ------------------------------------------------------------------ sources
class _Source:
    def __init__(self, name): self.name = name
    def __eq__(self, o): return isinstance(o, _Source) and o.name == self.name
    def __hash__(self): return hash(self.name)
class _Scene:
    def __init__(self, name): self.name = name
class _Item:
    def __init__(self, scene, id): self.scene, self.id = scene, id

def obs_get_source_by_name(n): return _Source(n) if _call("source_exists", n) else None
def obs_source_release(s): pass
def source_list_release(l): pass
def sceneitem_list_release(l): pass
def obs_scene_release(s): pass
def obs_sceneitem_release(s): pass
def _info(s): return _call("source_info", s.name) or {}
def obs_source_get_name(s): return s.name
def obs_source_get_id(s): return _info(s).get("id", "")
def obs_source_get_unversioned_id(s): return _info(s).get("id", "")
def obs_source_get_settings(s): return _Data(_info(s).get("settings", {}))
def obs_source_update(s, d): _call("source_update", s.name, d.d)
def obs_source_enabled(s): return _info(s).get("enabled", True)
def obs_source_muted(s): return _info(s).get("muted", False)
def obs_source_get_volume(s): return _info(s).get("volume", 1.0)
def obs_source_set_enabled(s, v): _call("source_set", s.name, "enabled", bool(v))
def obs_source_set_muted(s, v): _call("source_set", s.name, "muted", bool(v))
def obs_source_set_volume(s, v): _call("source_set", s.name, "volume", float(v))
def obs_enum_sources(): return [_Source(n) for n in _call("enum_sources")]

def obs_frontend_get_scene_names(): return _call("scene_names")
def obs_frontend_get_scenes(): return [_Source(n) for n in _call("scene_names")]
def obs_frontend_get_current_scene(): return _Source(_call("current_scene"))
def obs_frontend_get_current_preview_scene():
    n = _call("preview_scene")
    return _Source(n) if n is not None else None
def obs_frontend_set_current_scene(s): _call("set_current_scene", s.name)
def obs_frontend_set_current_preview_scene(s): _call("set_preview_scene", s.name)
def obs_scene_from_source(s): return _Scene(s.name) if _info(s).get("is_scene") else None
obs_group_from_source = obs_scene_from_source
def obs_scene_get_source(sc): return _Source(sc.name)
def obs_scene_find_source(sc, n):
    r = _call("find_item", sc.name, n, False)
    return _Item(*r) if r else None
def obs_scene_find_source_recursive(sc, n):
    r = _call("find_item", sc.name, n, True)
    return _Item(*r) if r else None
def obs_scene_enum_items(sc): return [_Item(sc.name, i["id"]) for i in _call("scene_items", sc.name)]
def _it(i): return _call("item_get", i.scene, i.id) or {}
def obs_sceneitem_visible(i): return _it(i).get("visible", False)
def obs_sceneitem_locked(i): return _it(i).get("locked", False)
def obs_sceneitem_get_id(i): return i.id
def obs_sceneitem_get_source(i):
    s = _it(i).get("source")
    return _Source(s) if s else None
def obs_sceneitem_get_scene(i): return _Scene(i.scene)
def obs_sceneitem_set_visible(i, v): _call("item_set", i.scene, i.id, "visible", bool(v))
def obs_sceneitem_set_locked(i, v): _call("item_set", i.scene, i.id, "locked", bool(v))
def obs_sceneitem_set_rot(i, v): _call("item_set", i.scene, i.id, "rot", float(v))
def obs_sceneitem_get_rot(i): return _it(i).get("rot", 0.0)
class vec2:
    def __init__(self): self.x, self.y = 0.0, 0.0
def obs_sceneitem_get_pos(i, out): out.x, out.y = _it(i).get("pos", [0, 0])
def obs_sceneitem_set_pos(i, v): _call("item_set", i.scene, i.id, "pos", [v.x, v.y])
def obs_sceneitem_get_scale(i, out): out.x, out.y = _it(i).get("scale", [1, 1])
def obs_sceneitem_set_scale(i, v): _call("item_set", i.scene, i.id, "scale", [v.x, v.y])

# ------------------------------------------------------------------ outputs
def obs_frontend_streaming_start(): _call("output_set", "streaming", True)
def obs_frontend_streaming_stop(): _call("output_set", "streaming", False)
def obs_frontend_recording_start(): _call("output_set", "recording", True)
def obs_frontend_recording_stop(): _call("output_set", "recording", False)
def obs_frontend_replay_buffer_start(): _call("output_set", "replay_buffer", True)
def obs_frontend_replay_buffer_stop(): _call("output_set", "replay_buffer", False)
def obs_frontend_streaming_active(): return _call("output_active", "streaming")
def obs_frontend_recording_active(): return _call("output_active", "recording")
def obs_frontend_replay_buffer_active(): return _call("output_active", "replay_buffer")
def obs_frontend_replay_buffer_save(): _call("replay_save")
def obs_frontend_preview_program_mode_active(): return _call("studio_mode")
def obs_get_version_string(): return "31.0.0 (obs-rust)"

# ------------------------------------------------------------------ properties
class _Props:
    def __init__(self): self.props, self.buttons = [], {}
class _Prop:
    def __init__(self, props, d): self.props, self.d = props, d

def obs_properties_create(): return _Props()
def obs_properties_destroy(p): pass
def _add(p, name, desc, kind, **kw):
    d = dict(name=name, desc=desc, kind=kind, **kw)
    p.props.append(d)
    return _Prop(p, d)
def obs_properties_add_text(p, n, d, t=0): return _add(p, n, d, "text", multiline=t == 2, password=t == 1)
def obs_properties_add_int(p, n, d, mn, mx, st): return _add(p, n, d, "int", min=mn, max=mx, step=st, slider=False)
def obs_properties_add_int_slider(p, n, d, mn, mx, st): return _add(p, n, d, "int", min=mn, max=mx, step=st, slider=True)
def obs_properties_add_float(p, n, d, mn, mx, st): return _add(p, n, d, "float", min=mn, max=mx, step=st, slider=False)
def obs_properties_add_float_slider(p, n, d, mn, mx, st): return _add(p, n, d, "float", min=mn, max=mx, step=st, slider=True)
def obs_properties_add_bool(p, n, d): return _add(p, n, d, "bool")
def obs_properties_add_color(p, n, d): return _add(p, n, d, "color")
def obs_properties_add_list(p, n, d, t, f): return _add(p, n, d, "list", editable=t == 1, items=[])
def obs_properties_add_path(p, n, d, t, flt, default): return _add(p, n, d, "path", filter=flt or "")
def obs_properties_add_button(p, n, d, cb):
    p.buttons[n] = cb
    return _add(p, n, d, "button")
def obs_property_list_add_string(pr, l, v): pr.d["items"].append([l, str(v)])
obs_property_list_add_int = obs_property_list_add_string
obs_property_list_add_float = obs_property_list_add_string
def obs_property_list_clear(pr): pr.d["items"].clear()
def obs_property_set_long_description(pr, s): pass
def obs_property_set_modified_callback(pr, cb): pass

# ------------------------------------------------------------------ runtime
_cur = None   # script being run

class _Script:
    def __init__(self, path):
        self.path = path
        self.ns = None
        self.timers = []   # [fn, interval_ms, elapsed]
        self.events = []
        self.settings = _Data()
        self.log = []

def timer_add(fn, ms): _cur.timers.append([fn, max(1.0, float(ms)), 0.0])
def timer_remove(fn): _cur.timers[:] = [t for t in _cur.timers if t[0] != fn]
def obs_frontend_add_event_callback(fn): _cur.events.append(fn)
def obs_frontend_remove_event_callback(fn): _cur.events[:] = [f for f in _cur.events if f != fn]
def script_log(level, msg):
    lv = {100: "error", 200: "warning", 400: "debug"}.get(level, "info")
    _cur.log.append("[%s] %s" % (lv, msg))

_scripts = {}

class _Out:
    def __init__(self, s): self.s = s
    def write(self, t):
        t = t.rstrip("\n")
        if t: self.s.log.append(t)
    def flush(self): pass

def _run(s, fn):
    global _cur
    _cur = s
    old = _sys.stdout
    _sys.stdout = _Out(s)
    try:
        fn()
        return None
    except Exception:
        return _tb.format_exc()
    finally:
        _sys.stdout = old

def _fn(s, name):
    return s.ns.get(name) if s.ns else None

def load(id, path, settings):
    s = _Script(path)
    _scripts[id] = s
    s.settings = _Data(settings)
    res = {"description": "", "error": None}
    def go():
        import os
        code = open(path, encoding="utf-8").read()
        mod = _types.ModuleType(os.path.splitext(os.path.basename(path))[0])
        mod.__file__ = path
        mod.script_path = lambda: os.path.dirname(path) + "/"
        s.ns = mod.__dict__
        d = os.path.dirname(path)
        if d not in _sys.path: _sys.path.append(d)
        old = _sys.stdout
        _sys.stdout = _Out(s)
        try:
            exec(compile(code, path, "exec"), s.ns)
            f = _fn(s, "script_description")
            if f: res["description"] = f()
            for n in ("script_defaults", "script_update", "script_load"):
                f = _fn(s, n)
                if f: f(s.settings)
        finally:
            _sys.stdout = old
    res["error"] = _run(s, go)
    return res

def _props(s):
    f = _fn(s, "script_properties")
    return f() if f else None

def properties(id):
    s = _scripts[id]
    out = []
    def go():
        p = _props(s)
        if p: out.extend(p.props)
    _run(s, go)
    return out

def _settings_out(s):
    d = dict(s.settings.d)
    if s.settings.defaults: d["\u0001defaults"] = dict(s.settings.defaults)
    return d

def update(id, settings):
    s = _scripts[id]
    s.settings.d = {k: v for k, v in settings.items() if k != "\u0001defaults"}
    f = _fn(s, "script_update")
    err = _run(s, lambda: f(s.settings)) if f else None
    return {"settings": _settings_out(s), "error": err}

def button(id, name):
    s = _scripts[id]
    def go():
        p = _props(s)
        if p and name in p.buttons: p.buttons[name](p, None)
    return _run(s, go)

def tick(id, dt):
    s = _scripts[id]
    err = None
    for t in list(s.timers):
        t[2] += dt * 1000.0
        if t[2] >= t[1]:
            t[2] = 0.0 if t[2] - t[1] > t[1] else t[2] - t[1]
            err = _run(s, t[0]) or err
    f = _fn(s, "script_tick")
    if f: err = _run(s, lambda: f(dt)) or err
    return err

def event(id, ev):
    s = _scripts[id]
    err = None
    for f in list(s.events):
        err = _run(s, lambda: f(ev)) or err
    return err

def settings(id):
    return _settings_out(_scripts[id])

def save(id):
    s = _scripts[id]
    f = _fn(s, "script_save")
    if f: _run(s, lambda: f(s.settings))
    return dict(s.settings.d)

def unload(id):
    s = _scripts.pop(id, None)
    if s:
        f = _fn(s, "script_unload")
        if f: _run(s, f)

def take_log(id):
    s = _scripts.get(id)
    if not s: return []
    l, s.log = s.log, []
    return l

def rpc(cmd):
    c = _json.loads(cmd)
    return _json.dumps(globals()[c["f"]](*c["a"]))
