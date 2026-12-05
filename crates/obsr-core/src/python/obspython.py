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
def obs_source_get_name(s): return s.name.split("\x1f")[-1]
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


# ------------------------------------------------------------------ constants
OBS_ORDER_MOVE_UP, OBS_ORDER_MOVE_DOWN, OBS_ORDER_MOVE_TOP, OBS_ORDER_MOVE_BOTTOM = 0, 1, 2, 3
OBS_ALIGN_CENTER, OBS_ALIGN_LEFT, OBS_ALIGN_RIGHT, OBS_ALIGN_TOP, OBS_ALIGN_BOTTOM = 0, 1, 2, 4, 8
(OBS_BOUNDS_NONE, OBS_BOUNDS_STRETCH, OBS_BOUNDS_SCALE_INNER, OBS_BOUNDS_SCALE_OUTER,
 OBS_BOUNDS_SCALE_TO_WIDTH, OBS_BOUNDS_SCALE_TO_HEIGHT, OBS_BOUNDS_MAX_ONLY) = range(7)
(OBS_SCALE_DISABLE, OBS_SCALE_POINT, OBS_SCALE_BICUBIC, OBS_SCALE_BILINEAR,
 OBS_SCALE_LANCZOS, OBS_SCALE_AREA) = range(6)
(OBS_BLEND_NORMAL, OBS_BLEND_ADDITIVE, OBS_BLEND_SUBTRACT, OBS_BLEND_SCREEN,
 OBS_BLEND_MULTIPLY, OBS_BLEND_LIGHTEN, OBS_BLEND_DARKEN) = range(7)
(OBS_MEDIA_STATE_NONE, OBS_MEDIA_STATE_PLAYING, OBS_MEDIA_STATE_OPENING,
 OBS_MEDIA_STATE_BUFFERING, OBS_MEDIA_STATE_PAUSED, OBS_MEDIA_STATE_STOPPED,
 OBS_MEDIA_STATE_ENDED, OBS_MEDIA_STATE_ERROR) = range(8)
(OBS_MONITORING_TYPE_NONE, OBS_MONITORING_TYPE_MONITOR_ONLY,
 OBS_MONITORING_TYPE_MONITOR_AND_OUTPUT) = range(3)
OBS_SOURCE_TYPE_INPUT, OBS_SOURCE_TYPE_FILTER, OBS_SOURCE_TYPE_TRANSITION, OBS_SOURCE_TYPE_SCENE = range(4)

class vec2:
    def __init__(self): self.x, self.y = 0.0, 0.0
class obs_sceneitem_crop:
    def __init__(self): self.left = self.top = self.right = self.bottom = 0
class obs_transform_info:
    def __init__(self):
        self.pos, self.scale, self.bounds = vec2(), vec2(), vec2()
        self.rot, self.alignment, self.bounds_type, self.bounds_alignment = 0.0, 5, 0, 0
        self.crop_to_bounds = False

# ------------------------------------------------------------------ sources (more)
def obs_source_create(id, name, settings=None, hotkeys=None):
    return _Source(_call("source_create", id, name, settings.d if settings else {}))
obs_source_create_private = obs_source_create
def obs_source_remove(s): _call("source_remove", s.name)
def obs_source_set_name(s, n):
    if "\x1f" in s.name:
        _call("source_set", s.name, "name", n)
        s.name = s.name.split("\x1f")[0] + "\x1f" + n
    elif _call("source_rename", s.name, n): s.name = n
def obs_source_get_uuid(s): return _info(s).get("uuid", "")
def obs_get_source_by_uuid(u):
    n = _call("source_by_uuid", u)
    return _Source(n) if n else None
def obs_source_get_width(s): return _call("source_size", s.name)[0] if _call("source_exists", s.name) else 0
def obs_source_get_height(s): return _call("source_size", s.name)[1] if _call("source_exists", s.name) else 0
def obs_source_get_base_width(s): return obs_source_get_width(s)
def obs_source_get_base_height(s): return obs_source_get_height(s)
def obs_source_get_type(s):
    i = _info(s)
    if i.get("is_filter"): return OBS_SOURCE_TYPE_FILTER
    if i.get("is_scene") or i.get("is_group"): return OBS_SOURCE_TYPE_SCENE
    return OBS_SOURCE_TYPE_INPUT
def obs_source_is_scene(s): return bool(_info(s).get("is_scene"))
def obs_source_is_group(s): return bool(_info(s).get("is_group"))
def obs_source_get_flags(s): return _info(s).get("flags", 0)
def obs_source_get_audio_mixers(s): return _info(s).get("mixers", 0)
def obs_source_set_audio_mixers(s, v): _call("source_set", s.name, "mixers", int(v))
def obs_source_get_balance_value(s): return _info(s).get("balance", 0.5)
def obs_source_set_balance_value(s, v): _call("source_set", s.name, "balance", float(v))
def obs_source_get_sync_offset(s): return _info(s).get("sync", 0)
def obs_source_set_sync_offset(s, v): _call("source_set", s.name, "sync", int(v))
def obs_source_get_monitoring_type(s): return _info(s).get("monitoring_type", 0)
def obs_source_set_monitoring_type(s, v): _call("source_set", s.name, "monitoring_type", int(v))
def obs_source_get_private_settings(s): return _Data(_info(s).get("private_settings", {}))
def obs_source_reset_settings(s, d): _call("source_set", s.name, "settings_reset", d.d if d else {})
def obs_source_get_filter_by_name(s, n):
    return _Source(s.name + "\x1f" + n) if n in _info(s).get("filters", []) else None
def obs_source_enum_filters(s): return [_Source(s.name + "\x1f" + f) for f in _info(s).get("filters", [])]
def obs_source_filter_count(s): return len(_info(s).get("filters", []))
def obs_source_filter_add(s, f): _call("filter_add", s.name, f.name)
def obs_source_filter_remove(s, f):
    n = f.name if "\x1f" in f.name else s.name + "\x1f" + f.name
    _call("source_remove", n)
def obs_source_filter_set_order(s, f, how): _call("filter_set_order", f.name, int(how))
def obs_filter_get_parent(f):
    return _Source(f.name.split("\x1f")[0]) if "\x1f" in f.name else None
def obs_source_get_display_name(id): return id

def _media(s, act="", arg=0): return _call("media", s.name, act, arg) or {}
def obs_source_media_play_pause(s, pause): _call("media", s.name, "play_pause", bool(pause))
def obs_source_media_restart(s): _media(s, "restart")
def obs_source_media_stop(s): _media(s, "stop")
def obs_source_media_get_state(s): return _media(s).get("state", 0)
def obs_source_media_get_time(s): return _media(s).get("time", 0)
def obs_source_media_set_time(s, ms): _media(s, "set_time", int(ms))
def obs_source_media_get_duration(s): return _media(s).get("duration", 0)

# ------------------------------------------------------------------ scenes (more)
def obs_scene_create(name): return _Scene(_call("source_create", "scene", name, {}))
def obs_scene_get_ref(sc): return sc
def obs_source_get_ref(s): return s
def obs_scene_add(sc, s):
    i = _call("scene_add", sc.name, s.name)
    return _Item(sc.name, i) if i is not None else None
def obs_scene_find_sceneitem_by_id(sc, id):
    return _Item(sc.name, id) if any(i["id"] == id for i in _call("scene_items", sc.name)) else None
def obs_group_from_source(s): return _Scene(s.name) if _info(s).get("is_group") else None
def obs_sceneitem_is_group(i): return bool(_info(obs_sceneitem_get_source(i)).get("is_group"))
def obs_sceneitem_remove(i): _call("item_remove", i.scene, i.id)
def obs_sceneitem_set_order(i, how): _call("item_order", i.scene, i.id, "move", int(how))
def obs_sceneitem_set_order_position(i, p): _call("item_order", i.scene, i.id, "position", int(p))
def obs_sceneitem_get_order_position(i): return _call("item_index", i.scene, i.id)
def obs_sceneitem_get_alignment(i): return _it(i).get("alignment", 5)
def obs_sceneitem_set_alignment(i, v): _call("item_set", i.scene, i.id, "alignment", int(v))
def obs_sceneitem_get_bounds_type(i): return _it(i).get("bounds_type", 0)
def obs_sceneitem_set_bounds_type(i, v): _call("item_set", i.scene, i.id, "bounds_type", int(v))
def obs_sceneitem_get_bounds_alignment(i): return _it(i).get("bounds_alignment", 0)
def obs_sceneitem_set_bounds_alignment(i, v): _call("item_set", i.scene, i.id, "bounds_alignment", int(v))
def obs_sceneitem_get_bounds(i, out): out.x, out.y = _it(i).get("bounds", [0, 0])
def obs_sceneitem_set_bounds(i, v): _call("item_set", i.scene, i.id, "bounds", [v.x, v.y])
def obs_sceneitem_get_bounds_crop(i): return _it(i).get("crop_to_bounds", False)
def obs_sceneitem_set_bounds_crop(i, v): _call("item_set", i.scene, i.id, "crop_to_bounds", bool(v))
def obs_sceneitem_get_crop(i, out): out.left, out.top, out.right, out.bottom = _it(i).get("crop", [0, 0, 0, 0])
def obs_sceneitem_set_crop(i, c): _call("item_set", i.scene, i.id, "crop", [c.left, c.top, c.right, c.bottom])
def obs_sceneitem_get_scale_filter(i): return _it(i).get("scale_filter", 0)
def obs_sceneitem_set_scale_filter(i, v): _call("item_set", i.scene, i.id, "scale_filter", int(v))
def obs_sceneitem_get_blending_mode(i): return _it(i).get("blend", 0)
def obs_sceneitem_set_blending_mode(i, v): _call("item_set", i.scene, i.id, "blend", int(v))
def obs_sceneitem_get_private_settings(i): return _Data(_it(i).get("private_settings", {}))
def obs_sceneitem_get_info2(i, t):
    d = _it(i)
    t.pos.x, t.pos.y = d.get("pos", [0, 0]); t.scale.x, t.scale.y = d.get("scale", [1, 1])
    t.bounds.x, t.bounds.y = d.get("bounds", [0, 0]); t.rot = d.get("rot", 0.0)
    t.alignment, t.bounds_type = d.get("alignment", 5), d.get("bounds_type", 0)
    t.bounds_alignment, t.crop_to_bounds = d.get("bounds_alignment", 0), d.get("crop_to_bounds", False)
obs_sceneitem_get_info = obs_sceneitem_get_info2
def obs_sceneitem_set_info2(i, t):
    for k, v in (("pos", [t.pos.x, t.pos.y]), ("scale", [t.scale.x, t.scale.y]), ("bounds", [t.bounds.x, t.bounds.y]),
                 ("rot", t.rot), ("alignment", t.alignment), ("bounds_type", t.bounds_type),
                 ("bounds_alignment", t.bounds_alignment), ("crop_to_bounds", t.crop_to_bounds)):
        _call("item_set", i.scene, i.id, k, v)
obs_sceneitem_set_info = obs_sceneitem_set_info2

# ------------------------------------------------------------------ frontend (more)
def obs_frontend_get_transitions(): return [_Source(n) for n in _call("transitions")["list"]]
def obs_frontend_get_current_transition(): return _Source(_call("transitions")["current"])
def obs_frontend_set_current_transition(t): _call("set_transition", t.name)
def obs_frontend_get_transition_duration(): return _call("transitions")["duration"]
def obs_frontend_set_transition_duration(ms): _call("set_transition_duration", int(ms))
def obs_frontend_preview_program_trigger_transition(): _call("studio_transition")
def obs_frontend_set_preview_program_mode(on): _call("set_studio_mode", bool(on))
def obs_frontend_set_tbar_position(p): _call("tbar", int(p))
def obs_frontend_release_tbar(): _call("release_tbar")
def obs_frontend_get_profiles(): return _call("profiles")["list"]
def obs_frontend_get_current_profile(): return _call("profiles")["current"]
def obs_frontend_set_current_profile(n): _call("set_profile", n)
def obs_frontend_create_profile(n): _call("create_profile", n)
def obs_frontend_delete_profile(n): _call("delete_profile", n)
def obs_frontend_get_scene_collections(): return _call("collections")["list"]
def obs_frontend_get_current_scene_collection(): return _call("collections")["current"]
def obs_frontend_set_current_scene_collection(n): _call("set_collection", n)
def obs_frontend_add_scene_collection(n): _call("add_collection", n); return True
def obs_frontend_recording_pause(p): _call("recording_pause", bool(p))
def obs_frontend_recording_paused(): return _call("recording_paused")
def obs_frontend_recording_split_file(): return _call("recording_split")
def obs_frontend_recording_add_chapter(n=None): return _call("recording_add_chapter", n)
def obs_frontend_get_last_recording(): return _call("record_output_path")
def obs_frontend_get_last_replay(): return _call("last_replay")
def obs_frontend_start_virtualcam(): _call("virtualcam_set", True)
def obs_frontend_stop_virtualcam(): _call("virtualcam_set", False)
def obs_frontend_virtualcam_active(): return _call("virtualcam_active")
def obs_frontend_take_screenshot(): _call("screenshot", None)
def obs_frontend_take_source_screenshot(s): _call("screenshot", s.name)
def obs_frontend_open_source_properties(s): _call("open_properties", s.name)
def obs_frontend_open_source_filters(s): _call("open_filters", s.name)
def obs_frontend_open_source_interaction(s): _call("open_interaction", s.name)
def obs_frontend_open_projector(t, monitor, geometry, name): _call("open_projector", t, monitor, geometry, name)
def obs_frontend_get_current_record_output_path(): return _call("record_output_path")
def obs_frontend_get_scene_collection_names(): return obs_frontend_get_scene_collections()

# ------------------------------------------------------------------ hotkeys
OBS_INVALID_HOTKEY_ID = -1
def obs_hotkey_register_frontend(name, desc, cb):
    _cur.hotkeys[name] = cb
    _call("hotkey_register", name, name, desc)
    return name
def obs_hotkey_unregister(cb):
    for k, v in list(_cur.hotkeys.items()):
        if v == cb: del _cur.hotkeys[k]
def obs_hotkey_save(id): return _Array([_Data(x) for x in _call("hotkey_get", id)])
def obs_hotkey_load(id, arr): _call("hotkey_set", id, [x.d for x in arr.items] if arr else [])
def obs_data_set_array(d, k, a): d.d[k] = [x.d for x in a.items]
def obs_data_array_create(): return _Array([])
def obs_data_array_push_back(a, d): a.items.append(d)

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
        self.hotkeys = {}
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

def hotkey(id, name, pressed):
    s = _scripts[id]
    f = s.hotkeys.get(name)
    return _run(s, lambda: f(bool(pressed))) if f else None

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

# ------------------------------------------------------------------ script sources
OBS_SOURCE_TYPE_INPUT, OBS_SOURCE_TYPE_FILTER, OBS_SOURCE_TYPE_TRANSITION = 0, 1, 2
OBS_SOURCE_VIDEO, OBS_SOURCE_AUDIO, OBS_SOURCE_ASYNC, OBS_SOURCE_CUSTOM_DRAW = 1, 2, 4, 8
OBS_SOURCE_INTERACTION, OBS_SOURCE_COMPOSITE, OBS_SOURCE_DO_NOT_DUPLICATE = 32, 64, 128
OBS_SOURCE_CAP_DISABLED, OBS_SOURCE_SRGB = 1024, 16384
(OBS_EFFECT_DEFAULT, OBS_EFFECT_DEFAULT_RECT, OBS_EFFECT_OPAQUE, OBS_EFFECT_SOLID, OBS_EFFECT_BICUBIC,
 OBS_EFFECT_LANCZOS, OBS_EFFECT_BILINEAR_LOWRES, OBS_EFFECT_PREMULTIPLIED_ALPHA, OBS_EFFECT_REPEAT,
 OBS_EFFECT_AREA) = range(10)
GS_FLIP_U, GS_FLIP_V = 1, 2
GS_CLEAR_COLOR, GS_CLEAR_DEPTH, GS_CLEAR_STENCIL = 1, 2, 4

class obs_source_info:
    def __init__(self):
        self.id = None; self.type = 0; self.output_flags = 0; self.type_data = None

_types_by_id = {}   # id -> (script, info)
_inst = {}          # name -> [script, info, data, settings]

def obs_register_source(info):
    if info is not None and getattr(info, "id", None):
        _types_by_id[info.id] = (_cur, info)

class _Gs:
    ops = None; stack = []; m = [1, 0, 0, 1, 0, 0]; color = 0xffffffff; tex = None; effect = None
_G = _Gs()
def _mul(m, n):
    return [m[0]*n[0] + m[2]*n[1], m[1]*n[0] + m[3]*n[1], m[0]*n[2] + m[2]*n[3], m[1]*n[2] + m[3]*n[3],
            m[0]*n[4] + m[2]*n[5] + m[4], m[1]*n[4] + m[3]*n[5] + m[5]]
def obs_enter_graphics(): pass
def obs_leave_graphics(): pass
def gs_matrix_push(): _G.stack.append(list(_G.m))
def gs_matrix_pop(): _G.m = _G.stack.pop() if _G.stack else [1, 0, 0, 1, 0, 0]
def gs_matrix_identity(): _G.m = [1, 0, 0, 1, 0, 0]
def gs_matrix_translate3f(x, y, z=0): _G.m = _mul(_G.m, [1, 0, 0, 1, x, y])
def gs_matrix_scale3f(x, y, z=1): _G.m = _mul(_G.m, [x, 0, 0, y, 0, 0])
def gs_matrix_rotaa4f(x, y, z, r):
    import math
    if z: c, s_ = math.cos(r), math.sin(r); _G.m = _mul(_G.m, [c, s_, -s_, c, 0, 0])
for _n in ["gs_blend_state_push", "gs_blend_state_pop", "gs_blend_function", "gs_blend_function_separate",
           "gs_enable_blending", "gs_reset_blend_state", "gs_enable_framebuffer_srgb", "gs_set_linear_srgb",
           "gs_technique_end_pass", "gs_technique_end"]:
    globals()[_n] = lambda *a: None
def gs_framebuffer_srgb_enabled(): return False
def gs_get_linear_srgb(): return False
def gs_clear(flags, color=None, depth=0, stencil=0):
    if _G.ops is not None: del _G.ops[:]
class _Effect:
    def __init__(self, kind): self.kind = kind; self.loops = 0
class _Param:
    def __init__(self, e, n): self.e = e; self.name = n
def obs_get_base_effect(kind): return _Effect(kind)
def gs_effect_get_param_by_name(e, n): return _Param(e, n)
def gs_effect_get_technique(e, n): return _Param(e, n)
def gs_technique_begin(t): return 1
def gs_technique_begin_pass(t, i): return True
def gs_effect_loop(e, tech):
    if e is None: return False
    e.loops += 1
    if e.loops == 1:
        _G.effect = e; return True
    e.loops = 0; return False
def gs_effect_set_color(p, c):
    if p is not None and p.name == "color": _G.color = c
class vec4:
    def __init__(self): self.x = self.y = self.z = self.w = 0.0
def vec4_set(v, x, y, z, w): v.x, v.y, v.z, v.w = x, y, z, w
def vec4_from_rgba(v, c):
    v.x, v.y, v.z, v.w = (c & 255) / 255, (c >> 8 & 255) / 255, (c >> 16 & 255) / 255, (c >> 24 & 255) / 255
def gs_effect_set_vec4(p, v):
    if p is not None and p.name == "color":
        b = lambda x: max(0, min(255, int(x * 255 + 0.5)))
        _G.color = b(v.w) << 24 | b(v.x) << 16 | b(v.y) << 8 | b(v.z)
def gs_effect_set_texture(p, t):
    if p is not None and p.name == "image": _G.tex = t
gs_effect_set_texture_srgb = gs_effect_set_texture
class _Tex:
    def __init__(self, img, cx, cy): self.img, self.cx, self.cy = img, cx, cy
def _sprite(tex, w, h, sub=None):
    if _G.ops is None: return
    solid = _G.effect is not None and _G.effect.kind == OBS_EFFECT_SOLID
    op = {"m": list(_G.m), "w": w, "h": h, "color": _G.color if solid else 0xffffffff}
    tex = tex or _G.tex
    if not solid and tex is not None and getattr(tex, "img", None): op["img"] = tex.img
    if sub: op["sx"], op["sy"], op["sw"], op["sh"] = sub
    _G.ops.append(op)
def gs_draw_sprite(tex, flags, w, h):
    if not w and tex is not None: w, h = tex.cx, tex.cy
    _sprite(tex, w, h)
def gs_draw_sprite_subregion(tex, flags, x, y, cx, cy): _sprite(tex, cx, cy, (x, y, cx, cy))
def obs_source_draw(tex, x, y, cx, cy, flip):
    gs_matrix_push(); gs_matrix_translate3f(x, y, 0)
    e, _G.effect = _G.effect, None
    if not cx and tex is not None: cx, cy = tex.cx, tex.cy
    _sprite(tex, cx, cy); _G.effect = e; gs_matrix_pop()
def gs_texture_get_width(t): return t.cx if t else 0
def gs_texture_get_height(t): return t.cy if t else 0
class gs_image_file:
    def __init__(self): self.loaded = False; self.cx = self.cy = 0; self.texture = None; self._id = None
def gs_image_file_init(img, path):
    r = _call("load_image", path or "")
    if r:
        img._id, img.cx, img.cy = r; img.loaded = True; img.texture = _Tex(r[0], r[1], r[2])
    else:
        img.loaded = False
def gs_image_file_init_texture(img): pass
def gs_image_file_tick(img, ns): return False
def gs_image_file_update_texture(img): pass
def gs_image_file_free(img):
    if img is not None and img._id: _call("free_image", img._id); img._id = None

def _with_defaults(info, d):
    f = getattr(info, "get_defaults", None)
    s = _Data(d)
    if f: f(s)
    return s

def src_types(id):
    out = []
    for tid, (s, info) in _types_by_id.items():
        if s is not _scripts.get(id): continue
        name = tid
        f = getattr(info, "get_name", None)
        if f:
            try: name = f(info.type_data) or tid
            except Exception: pass
        out.append([tid, name, info.type])
    return out

def src_defaults(tid):
    s, info = _types_by_id[tid]
    d = _with_defaults(info, {})
    r = dict(d.defaults); r.update(d.d)
    return r

def src_create(tid, name, settings):
    s, info = _types_by_id[tid]
    st = _with_defaults(info, settings)
    res = [None]
    def go():
        f = getattr(info, "create", None)
        res[0] = f(st, _Source(name)) if f else None
    err = _run(s, go)
    _inst[name] = [s, info, res[0], st]
    return err

def src_update(name, settings):
    i = _inst.get(name)
    if not i: return None
    i[3] = _with_defaults(i[1], settings)
    f = getattr(i[1], "update", None)
    return _run(i[0], lambda: f(i[2], i[3])) if f else None

def src_destroy(name):
    i = _inst.pop(name, None)
    if not i: return None
    f = getattr(i[1], "destroy", None)
    return _run(i[0], lambda: f(i[2])) if f else None

def src_names(id):
    return [n for n, i in _inst.items() if i[0] is _scripts.get(id)]

def src_tick(name, secs):
    i = _inst.get(name)
    f = getattr(i[1], "video_tick", None) if i else None
    return _run(i[0], lambda: f(i[2], secs)) if f else None

def src_props(name):
    i = _inst.get(name)
    out = []
    f = getattr(i[1], "get_properties", None) if i else None
    if f:
        def go():
            p = f(i[2])
            if p: out.extend(p.props)
        _run(i[0], go)
    return out

def src_render(name):
    i = _inst.get(name)
    if not i: return None
    info, data = i[1], i[2]
    res = {"w": 0, "h": 0, "ops": []}
    def go():
        gw, gh = getattr(info, "get_width", None), getattr(info, "get_height", None)
        res["w"] = gw(data) if gw else 0
        res["h"] = gh(data) if gh else 0
        _G.ops, _G.stack, _G.m, _G.color, _G.tex, _G.effect = [], [], [1, 0, 0, 1, 0, 0], 0xffffffff, None, None
        f = getattr(info, "video_render", None)
        if f: f(data, obs_get_base_effect(OBS_EFFECT_DEFAULT))
        res["ops"] = _G.ops
        _G.ops = None
    err = _run(i[0], go)
    if err: res["error"] = err
    return res

def rpc(cmd):
    c = _json.loads(cmd)
    return _json.dumps(globals()[c["f"]](*c["a"]))
