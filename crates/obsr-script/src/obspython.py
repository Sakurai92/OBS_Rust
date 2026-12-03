# obspython shim for OBS_Rust: runs an OBS Python script in the user's own
# Python and talks to OBS_Rust with JSON lines on stdin/stdout.
# obs_data / properties live here; sources, scenes and frontend calls are
# forwarded to the application.
import sys, json, time, types, importlib.util, traceback, os

_out = sys.stdout
sys.stdout = sys.stderr  # print() in scripts goes to the log, not the protocol
_pending = []
_req = 0


def _send(o):
    _out.write(json.dumps(o, ensure_ascii=False) + "\n")
    _out.flush()


def _read():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    return json.loads(line)


def _rpc(m, *a):
    global _req
    _req += 1
    rid = _req
    _send({"t": "rpc", "id": rid, "m": m, "a": list(a)})
    while True:
        msg = _read()
        if msg.get("t") == "resp" and msg.get("id") == rid:
            return msg.get("r")
        _pending.append(msg)


obs = types.ModuleType("obspython")
sys.modules["obspython"] = obs

LOG = {"LOG_ERROR": 100, "LOG_WARNING": 200, "LOG_INFO": 300, "LOG_DEBUG": 400}
for k, v in LOG.items():
    setattr(obs, k, v)
CONSTS = dict(
    OBS_TEXT_DEFAULT=0, OBS_TEXT_PASSWORD=1, OBS_TEXT_MULTILINE=2, OBS_TEXT_INFO=3,
    OBS_COMBO_TYPE_INVALID=0, OBS_COMBO_TYPE_EDITABLE=1, OBS_COMBO_TYPE_LIST=2, OBS_COMBO_TYPE_RADIO=3,
    OBS_COMBO_FORMAT_INVALID=0, OBS_COMBO_FORMAT_INT=1, OBS_COMBO_FORMAT_FLOAT=2,
    OBS_COMBO_FORMAT_STRING=3, OBS_COMBO_FORMAT_BOOL=4,
    OBS_PATH_FILE=0, OBS_PATH_FILE_SAVE=1, OBS_PATH_DIRECTORY=2,
    OBS_EDITABLE_LIST_TYPE_STRINGS=0, OBS_EDITABLE_LIST_TYPE_FILES=1, OBS_EDITABLE_LIST_TYPE_FILES_AND_URLS=2,
    OBS_GROUP_NORMAL=1, OBS_GROUP_CHECKABLE=2,
)
for k, v in CONSTS.items():
    setattr(obs, k, v)
EVENTS = json.loads(os.environ.get("OBSR_EVENTS", "[]"))
for i, e in enumerate(EVENTS):
    setattr(obs, e, i)


def blog(level, msg):
    _send({"t": "log", "level": level, "msg": str(msg)})


obs.blog = blog
obs.script_log = blog
obs.script_path = lambda: os.path.dirname(os.path.abspath(SCRIPT)).replace("\\", "/") + "/"
_t0 = time.monotonic()
obs.os_gettime_ns = lambda: int((time.monotonic() - _t0) * 1e9)


# ---- obs_data
class Data:
    def __init__(self, v=None):
        self.v = dict(v or {})
        self.d = {}

    def get(self, k):
        return self.v[k] if k in self.v else self.d.get(k)


class DataArray:
    def __init__(self, a=None):
        self.a = list(a or [])


def _wrap(x):
    if isinstance(x, dict):
        return Data(x)
    if isinstance(x, list):
        return DataArray(x)
    return x


def _plain(x):
    if isinstance(x, Data):
        return dict(x.v)
    if isinstance(x, DataArray):
        return [(_plain(i)) for i in x.a]
    return x


obs.obs_data_create = lambda: Data()
obs.obs_data_create_from_json = lambda s: Data(json.loads(s))
obs.obs_data_get_json = lambda d: json.dumps(d.v)
obs.obs_data_get_string = lambda d, k: str(d.get(k) or "")
obs.obs_data_get_int = lambda d, k: int(d.get(k) or 0)
obs.obs_data_get_double = lambda d, k: float(d.get(k) or 0.0)
obs.obs_data_get_bool = lambda d, k: bool(d.get(k) or False)
obs.obs_data_get_obj = lambda d, k: Data(d.get(k)) if isinstance(d.get(k), dict) else None
obs.obs_data_get_array = lambda d, k: DataArray(d.get(k)) if isinstance(d.get(k), list) else None
obs.obs_data_has_user_value = lambda d, k: k in d.v
obs.obs_data_erase = lambda d, k: d.v.pop(k, None) and None
obs.obs_data_clear = lambda d: d.v.clear()
for _n in ["string", "int", "double", "bool", "obj", "array"]:
    def _mk(n):
        conv = {"int": int, "double": float, "bool": bool, "string": str}.get(n, _plain)
        def s(d, k, v):
            d.v[k] = conv(v) if n not in ("obj", "array") else _plain(v)
        def df(d, k, v):
            d.d[k] = conv(v) if n not in ("obj", "array") else _plain(v)
        return s, df
    _s, _d = _mk(_n)
    setattr(obs, "obs_data_set_" + _n, _s)
    setattr(obs, "obs_data_set_default_" + _n, _d)
obs.obs_data_array_create = lambda: DataArray()
obs.obs_data_array_count = lambda a: len(a.a)
obs.obs_data_array_item = lambda a, i: _wrap(a.a[i]) if 0 <= i < len(a.a) else None
obs.obs_data_array_push_back = lambda a, d: a.a.append(_plain(d))
obs.obs_data_array_erase = lambda a, i: a.a.pop(i) and None
for _n in ["obs_data_release", "obs_data_array_release", "obs_source_release", "source_list_release",
           "sceneitem_list_release", "obs_sceneitem_release", "obs_scene_release", "obs_properties_destroy",
           "obs_weak_source_release", "obs_source_addref", "obs_sceneitem_addref"]:
    setattr(obs, _n, lambda *a: None)


# ---- sources / scenes
class Source:
    def __init__(self, name):
        self.name = name


class Scene:
    def __init__(self, name):
        self.name = name


class SceneItem:
    def __init__(self, scene, id, source):
        self.scene, self.id, self.source = scene, id, source


obs.obs_get_source_by_name = lambda n: Source(n) if _rpc("source_id", n) is not None else None
obs.obs_source_get_name = lambda s: s.name.split("\x1f")[-1] if s else None
obs.obs_source_get_id = lambda s: _rpc("source_id", s.name)
obs.obs_source_get_unversioned_id = obs.obs_source_get_id
obs.obs_source_get_settings = lambda s: Data(_rpc("source_settings", s.name) or {})
obs.obs_source_update = lambda s, d: _rpc("update_source", s.name, d.v)
obs.obs_source_muted = lambda s: _rpc("source_muted", s.name)
obs.obs_source_set_muted = lambda s, b: _rpc("set_source_muted", s.name, bool(b))
obs.obs_source_get_volume = lambda s: _rpc("source_volume", s.name)
obs.obs_source_set_volume = lambda s, v: _rpc("set_source_volume", s.name, float(v))
obs.obs_enum_sources = lambda: [Source(n) for n in _rpc("sources")]
obs.obs_scene_from_source = lambda s: Scene(s.name) if _rpc("source_id", s.name) == "scene" else None
obs.obs_scene_get_source = lambda sc: Source(sc.name)


def _items(sc):
    return [SceneItem(sc.name, i[0], i[1]) for i in _rpc("scene_items", sc.name)]


obs.obs_scene_enum_items = _items
obs.obs_scene_find_source = lambda sc, n: next((i for i in _items(sc) if i.source == n), None)
obs.obs_scene_find_sceneitem_by_id = lambda sc, id: next((i for i in _items(sc) if i.id == id), None)
obs.obs_sceneitem_get_source = lambda i: Source(i.source)
obs.obs_sceneitem_get_id = lambda i: i.id
obs.obs_sceneitem_get_scene = lambda i: Scene(i.scene)
obs.obs_sceneitem_visible = lambda i: any(x[0] == i.id and x[2] for x in _rpc("scene_items", i.scene))
obs.obs_sceneitem_set_visible = lambda i, v: _rpc("set_item_visible", i.scene, i.id, bool(v))
obs.obs_frontend_get_scenes = lambda: [Source(n) for n in _rpc("scene_names")]
obs.obs_frontend_get_scene_names = lambda: _rpc("scene_names")
obs.obs_frontend_get_current_scene = lambda: Source(_rpc("current_scene"))
obs.obs_frontend_set_current_scene = lambda s: _rpc("set_current_scene", s.name)
obs.obs_frontend_get_current_preview_scene = lambda: Source(_rpc("preview_scene")) if _rpc("studio_mode") else None
obs.obs_frontend_set_current_preview_scene = lambda s: _rpc("set_preview_scene", s.name)
obs.obs_frontend_preview_program_mode_active = lambda: _rpc("studio_mode")
obs.obs_frontend_set_preview_program_mode = lambda b: _rpc("set_studio_mode", bool(b))
for _o in ["streaming", "recording", "replay_buffer", "virtualcam"]:
    setattr(obs, "obs_frontend_%s_start" % _o, (lambda o: lambda: _rpc("output", o, True))(_o))
    setattr(obs, "obs_frontend_%s_stop" % _o, (lambda o: lambda: _rpc("output", o, False))(_o))
    setattr(obs, "obs_frontend_%s_active" % _o, (lambda o: lambda: _rpc("output_active", o))(_o))
obs.obs_frontend_replay_buffer_save = lambda: _rpc("save_replay")
obs.obs_frontend_recording_pause = lambda b: _rpc("pause", bool(b))
obs.obs_frontend_recording_paused = lambda: _rpc("paused")

# ---- extended API (Rust EXT_API, answered by the host)
_EXT = []


class vec2:
    def __init__(self, x=0.0, y=0.0):
        self.x, self.y = x, y


obs.vec2 = vec2


def _mk_ext(name, kinds, ret):
    def f(*a):
        args, out = [], None
        for i, k in enumerate(kinds):
            v = a[i] if i < len(a) else None
            if k == "s":
                args.append(getattr(v, "name", None))
            elif k == "i":
                args.append([v.scene, v.id, v.source] if v else None)
            elif k == "d":
                args.append(dict(v.v) if v else {})
            elif k == "v":
                args.append([v.x, v.y] if v else None)
            elif k == "o":
                out = v
                args.append(None)
            else:
                args.append(v)
        r = _rpc("ext", name, *args)
        if out is not None and isinstance(r, list):
            out.x, out.y = r[0], r[1]
            return None
        if ret == "s":
            return Source(r) if r is not None else None
        if ret == "S":
            return [Source(n) for n in (r or [])]
        if ret == "i":
            return SceneItem(*r) if r else None
        if ret == "I":
            return [SceneItem(*x) for x in (r or [])]
        return r if ret == "v" else None
    return f


for _n, _k, _r in _EXT:
    setattr(obs, _n, _mk_ext(_n, _k, _r))

# ---- hotkeys
_hotkeys = {}
obs.OBS_INVALID_HOTKEY_ID = -1


def _hk_register(name, desc, cb):
    _hotkeys[name] = cb
    return _rpc("ext", "hotkey_register", name, desc) or 0


obs.obs_hotkey_register_frontend = _hk_register
obs.obs_hotkey_unregister = lambda *a: None
obs.obs_hotkey_save = lambda *a: DataArray()
obs.obs_hotkey_load = lambda *a: None
obs.obs_hotkey_get_id = lambda *a: 0

# ---- timers / events
_timers = []
_events = []


def timer_add(f, ms):
    _timers.append([f, max(1, ms) / 1000.0, time.monotonic() + max(1, ms) / 1000.0, False])


def timer_remove(f):
    for t in _timers:
        if t[0] == f:
            t[3] = True


obs.timer_add = timer_add
obs.timer_remove = timer_remove
obs.obs_frontend_add_event_callback = lambda f: _events.append(f)
obs.obs_frontend_remove_event_callback = lambda f: _events.remove(f) if f in _events else None


# ---- properties
class Props:
    def __init__(self):
        self.p = []


class Prop:
    def __init__(self, props, name, desc, kind, **kw):
        self.props, self.name, self.desc, self.kind = props, name, desc, kind
        self.kw = kw
        self.items = []
        self.visible, self.enabled, self.long = True, True, ""
        self.cb = None
        self.modified = None


def _add(props, name, desc, kind, **kw):
    p = Prop(props, name, desc, kind, **kw)
    props.p.append(p)
    return p


obs.obs_properties_create = lambda: Props()
obs.obs_properties_add_bool = lambda ps, n, d: _add(ps, n, d, "bool")
obs.obs_properties_add_int = lambda ps, n, d, a, b, s: _add(ps, n, d, "int", min=a, max=b, step=s, slider=False)
obs.obs_properties_add_int_slider = lambda ps, n, d, a, b, s: _add(ps, n, d, "int", min=a, max=b, step=s, slider=True)
obs.obs_properties_add_float = lambda ps, n, d, a, b, s: _add(ps, n, d, "float", min=a, max=b, step=s, slider=False)
obs.obs_properties_add_float_slider = lambda ps, n, d, a, b, s: _add(ps, n, d, "float", min=a, max=b, step=s, slider=True)
obs.obs_properties_add_text = lambda ps, n, d, t: _add(ps, n, d, "text", type=t)
obs.obs_properties_add_path = lambda ps, n, d, t, f=None, df=None: _add(ps, n, d, "path", type=t, filter=f or "", default=df or "")
obs.obs_properties_add_list = lambda ps, n, d, ct, fm: _add(ps, n, d, "list", ctype=ct, format=fm)
obs.obs_properties_add_color = lambda ps, n, d: _add(ps, n, d, "color")
obs.obs_properties_add_color_alpha = lambda ps, n, d: _add(ps, n, d, "color")
obs.obs_properties_add_font = lambda ps, n, d: _add(ps, n, d, "font")
obs.obs_properties_add_editable_list = lambda ps, n, d, *a: _add(ps, n, d, "editable_list")
obs.obs_properties_add_group = lambda ps, n, d, *a: _add(ps, n, d, "group")


def _button(ps, n, d, cb=None):
    p = _add(ps, n, d, "button")
    p.cb = cb
    return p


obs.obs_properties_add_button = _button
obs.obs_properties_get = lambda ps, n: next((p for p in ps.p if p.name == n), None)
for _n in ["string", "int", "float", "bool"]:
    setattr(obs, "obs_property_list_add_" + _n, lambda p, l, v: p.items.append([l, v]))
obs.obs_property_list_clear = lambda p: p.items.clear()


def _setattr(attr):
    def f(p, v):
        setattr(p, attr, v)
    return f


obs.obs_property_set_visible = _setattr("visible")
obs.obs_property_set_enabled = _setattr("enabled")
obs.obs_property_set_description = _setattr("desc")
obs.obs_property_set_long_description = _setattr("long")
obs.obs_property_set_modified_callback = _setattr("modified")
obs.obs_property_name = lambda p: p.name

# ---- run the script
SCRIPT = sys.argv[1]
settings = Data(json.loads(sys.argv[2]) if len(sys.argv) > 2 else {})
props = None
sys.path.insert(0, os.path.dirname(os.path.abspath(SCRIPT)))
spec = importlib.util.spec_from_file_location("obs_script", SCRIPT)
mod = importlib.util.module_from_spec(spec)


def _call(name, *a):
    f = getattr(mod, name, None)
    if callable(f):
        try:
            return f(*a)
        except Exception:
            blog(200, traceback.format_exc())
    return None


def _send_state():
    merged = dict(settings.d)
    merged.update(settings.v)
    _send({"t": "settings", "values": settings.v, "merged": merged})


def _send_props():
    global props
    props = _call("script_properties")
    out = []
    if isinstance(props, Props):
        for p in props.p:
            o = {"name": p.name, "desc": p.desc, "long": p.long, "kind": p.kind,
                 "visible": p.visible, "enabled": p.enabled, "items": p.items}
            o.update(p.kw)
            out.append(o)
    _send({"t": "props", "props": out})


try:
    spec.loader.exec_module(mod)
except Exception:
    _send({"t": "error", "msg": traceback.format_exc()})
    sys.exit(1)
_call("script_defaults", settings)
_send({"t": "description", "v": _call("script_description") or ""})
_call("script_load", settings)
_call("script_update", settings)
_send_state()
_send_props()
_send({"t": "ready"})

while True:
    msg = _pending.pop(0) if _pending else _read()
    t = msg.get("t")
    if t == "tick":
        _call("script_tick", msg.get("dt", 0.0))
        now = time.monotonic()
        _timers[:] = [x for x in _timers if not x[3]]
        for x in list(_timers):
            if now >= x[2] and not x[3]:
                x[2] = max(x[2] + x[1], now)
                try:
                    x[0]()
                except Exception:
                    blog(200, traceback.format_exc())
    elif t == "hotkey":
        f = _hotkeys.get(msg.get("name"))
        if f:
            try:
                f(bool(msg.get("pressed")))
            except Exception:
                blog(200, traceback.format_exc())
    elif t == "event":
        for f in list(_events):
            try:
                f(msg["id"])
            except Exception:
                blog(200, traceback.format_exc())
    elif t == "set":
        settings.v[msg["k"]] = msg["v"]
        refresh = False
        p = next((p for p in (props.p if isinstance(props, Props) else []) if p.name == msg["k"]), None)
        if p is not None and p.modified:
            try:
                refresh = bool(p.modified(props, p, settings))
            except Exception:
                blog(200, traceback.format_exc())
        _call("script_update", settings)
        _send_state()
        if refresh:
            _send_props()
    elif t == "click":
        p = next((p for p in (props.p if isinstance(props, Props) else []) if p.name == msg["k"]), None)
        if p is not None and p.cb:
            try:
                if p.cb(props, p):
                    _send_props()
            except Exception:
                blog(200, traceback.format_exc())
        _send_state()
    elif t == "props":
        _send_props()
    elif t == "save":
        _call("script_save", settings)
        _send_state()
    elif t == "unload":
        _call("script_unload")
        _send_state()
        _send({"t": "bye"})
        break
