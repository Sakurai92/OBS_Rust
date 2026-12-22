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
    /// Frontend calls that need the running app (media, transitions,
    /// profiles, screenshots, virtual camera, hotkeys ...). None = not handled.
    fn call(&self, _name: &str, _args: &[Value]) -> Option<Value> {
        None
    }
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
    hotkeys: RefCell<Vec<(String, RegistryKey)>>,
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
        Value::Array(a) => {
            let t = lua.create_table()?;
            for (i, x) in a.iter().enumerate() {
                t.set(i + 1, json_to_lua(lua, x)?)?;
            }
            LValue::Table(t)
        }
        Value::Object(o) => {
            let t = lua.create_table()?;
            for (k, x) in o {
                t.set(k.as_str(), json_to_lua(lua, x)?)?;
            }
            LValue::Table(t)
        }
    })
}

/// Lua value → JSON for `_obsr_call`: handles become names / [scene, id].
fn lua_to_json(v: &LValue) -> Value {
    match v {
        LValue::Nil => Value::Null,
        LValue::Boolean(b) => Value::Bool(*b),
        LValue::Integer(i) => Value::from(*i),
        LValue::Number(n) => serde_json::json!(n),
        LValue::String(s) => Value::String(s.to_string_lossy().to_string()),
        LValue::UserData(u) => {
            if let Ok(s) = u.borrow::<SourceH>() {
                Value::String(s.0.clone())
            } else if let Ok(s) = u.borrow::<SceneH>() {
                Value::String(s.0.clone())
            } else if let Ok(i) = u.borrow::<ItemH>() {
                serde_json::json!([i.0, i.1])
            } else if let Ok(d) = u.borrow::<Data>() {
                Value::Object(d.0.borrow().clone())
            } else if let Ok(d) = u.borrow::<DataArray>() {
                Value::Array(d.0.borrow().clone())
            } else {
                Value::Null
            }
        }
        LValue::Table(t) => {
            let n = t.raw_len();
            if n > 0 {
                Value::Array(
                    (1..=n)
                        .map(|i| lua_to_json(&t.raw_get::<LValue>(i).unwrap_or(LValue::Nil)))
                        .collect(),
                )
            } else {
                let mut m = Map::new();
                for (k, x) in t.clone().pairs::<String, LValue>().flatten() {
                    m.insert(k, lua_to_json(&x));
                }
                Value::Object(m)
            }
        }
        _ => Value::Null,
    }
}

/// obs_register_source + the recorded graphics subset (see script_gfx).
const LUA_SOURCES: &str = r#"
local o = obslua
for k, v in pairs({OBS_SOURCE_TYPE_INPUT=0, OBS_SOURCE_TYPE_FILTER=1, OBS_SOURCE_TYPE_TRANSITION=2,
  OBS_SOURCE_VIDEO=1, OBS_SOURCE_AUDIO=2, OBS_SOURCE_ASYNC=4, OBS_SOURCE_CUSTOM_DRAW=8,
  OBS_SOURCE_INTERACTION=32, OBS_SOURCE_COMPOSITE=64, OBS_SOURCE_DO_NOT_DUPLICATE=128,
  OBS_SOURCE_DEPRECATED=256, OBS_SOURCE_DO_NOT_SELF_MONITOR=512, OBS_SOURCE_CAP_DISABLED=1024,
  OBS_SOURCE_SRGB=16384,
  OBS_EFFECT_DEFAULT=0, OBS_EFFECT_DEFAULT_RECT=1, OBS_EFFECT_OPAQUE=2, OBS_EFFECT_SOLID=3,
  OBS_EFFECT_BICUBIC=4, OBS_EFFECT_LANCZOS=5, OBS_EFFECT_BILINEAR_LOWRES=6, OBS_EFFECT_PREMULTIPLIED_ALPHA=7,
  OBS_EFFECT_REPEAT=8, OBS_EFFECT_AREA=9,
  GS_FLIP_U=1, GS_FLIP_V=2, GS_CLEAR_COLOR=1, GS_CLEAR_DEPTH=2, GS_CLEAR_STENCIL=4,
  GS_BLEND_ZERO=0, GS_BLEND_ONE=1, GS_BLEND_SRCALPHA=4, GS_BLEND_INVSRCALPHA=5}) do
  if o[k] == nil then o[k] = v end
end
o._obsr_types = {}
o._obsr_inst = {}
function o.obs_register_source(info)
  if info and info.id then o._obsr_types[info.id] = info end
end
-- graphics recorder
local G = { ops = nil, stack = {}, m = {1,0,0,1,0,0}, color = 0xffffffff, tex = nil }
local function mul(m, n) -- m * n (apply n first)
  return { m[1]*n[1] + m[3]*n[2], m[2]*n[1] + m[4]*n[2], m[1]*n[3] + m[3]*n[4], m[2]*n[3] + m[4]*n[4],
           m[1]*n[5] + m[3]*n[6] + m[5], m[2]*n[5] + m[4]*n[6] + m[6] }
end
function o.obs_enter_graphics() end
function o.obs_leave_graphics() end
function o.gs_matrix_push() table.insert(G.stack, G.m) end
function o.gs_matrix_pop() G.m = table.remove(G.stack) or {1,0,0,1,0,0} end
function o.gs_matrix_identity() G.m = {1,0,0,1,0,0} end
function o.gs_matrix_translate3f(x, y, z) G.m = mul(G.m, {1,0,0,1,x or 0,y or 0}) end
function o.gs_matrix_scale3f(x, y, z) G.m = mul(G.m, {x or 1,0,0,y or 1,0,0}) end
function o.gs_matrix_rotaa4f(x, y, z, r) if (z or 0) ~= 0 then local c, s = math.cos(r), math.sin(r) G.m = mul(G.m, {c,s,-s,c,0,0}) end end
function o.gs_blend_state_push() end
function o.gs_blend_state_pop() end
function o.gs_blend_function() end
function o.gs_blend_function_separate() end
function o.gs_enable_blending() end
function o.gs_reset_blend_state() end
function o.gs_enable_framebuffer_srgb() end
function o.gs_framebuffer_srgb_enabled() return false end
function o.gs_get_linear_srgb() return false end
function o.gs_set_linear_srgb() end
function o.gs_clear(flags, color)
  if G.ops then
    for i = #G.ops, 1, -1 do G.ops[i] = nil end
  end
end
function o.obs_get_base_effect(kind) return { kind = kind, loops = 0 } end
function o.gs_effect_get_param_by_name(e, n) return { e = e, name = n } end
function o.gs_effect_get_technique(e, n) return { e = e, name = n } end
function o.gs_technique_begin(t) return 1 end
function o.gs_technique_begin_pass(t, i) return true end
function o.gs_technique_end_pass() end
function o.gs_technique_end() end
function o.gs_effect_loop(e, tech)
  if e == nil then return false end
  e.loops = (e.loops or 0) + 1
  if e.loops == 1 then G.effect = e return true end
  e.loops = 0
  return false
end
function o.gs_effect_set_color(p, c) if p and p.name == "color" then G.color = c end end
function o.gs_effect_set_vec4(p, v)
  if p and p.name == "color" and v then
    local function b(x) return math.max(0, math.min(255, math.floor((x or 0) * 255 + 0.5))) end
    G.color = b(v.w) * 16777216 + b(v.x) * 65536 + b(v.y) * 256 + b(v.z)
  end
end
function o.gs_effect_set_texture(p, t) if p and p.name == "image" then G.tex = t end end
function o.gs_effect_set_texture_srgb(p, t) o.gs_effect_set_texture(p, t) end
function o.vec4() return { x = 0, y = 0, z = 0, w = 0 } end
function o.vec4_set(v, x, y, z, w) v.x, v.y, v.z, v.w = x, y, z, w end
function o.vec4_from_rgba(v, c) v.x = (c % 256) / 255 v.y = (math.floor(c / 256) % 256) / 255 v.z = (math.floor(c / 65536) % 256) / 255 v.w = (math.floor(c / 16777216) % 256) / 255 end
local function sprite(tex, w, h, sub)
  if not G.ops then return end
  local solid = G.effect and G.effect.kind == o.OBS_EFFECT_SOLID
  local op = { m = { G.m[1], G.m[2], G.m[3], G.m[4], G.m[5], G.m[6] }, w = w, h = h,
               color = solid and G.color or 0xffffffff }
  tex = tex or G.tex
  if not solid and tex and tex.img then op.img = tex.img end
  if sub then op.sx, op.sy, op.sw, op.sh = sub[1], sub[2], sub[3], sub[4] end
  table.insert(G.ops, op)
end
function o.gs_draw_sprite(tex, flags, w, h)
  if (w or 0) == 0 and tex and tex.cx then w, h = tex.cx, tex.cy end
  sprite(tex, w, h)
end
function o.gs_draw_sprite_subregion(tex, flags, x, y, cx, cy) sprite(tex, cx, cy, { x, y, cx, cy }) end
function o.obs_source_draw(tex, x, y, cx, cy, flip)
  o.gs_matrix_push() o.gs_matrix_translate3f(x or 0, y or 0, 0)
  local e = G.effect G.effect = nil
  if (cx or 0) == 0 and tex then cx, cy = tex.cx, tex.cy end
  sprite(tex, cx, cy) G.effect = e o.gs_matrix_pop()
end
function o.gs_texture_get_width(t) return t and t.cx or 0 end
function o.gs_texture_get_height(t) return t and t.cy or 0 end
function o.gs_image_file() return { loaded = false, cx = 0, cy = 0 } end
function o.gs_image_file_init(img, path)
  local id, w, h = o._obsr_load_image(path or "")
  if id then img.loaded, img.cx, img.cy = true, w, h img.texture = { img = id, cx = w, cy = h } img._id = id
  else img.loaded = false end
end
function o.gs_image_file_init_texture(img) end
function o.gs_image_file_tick(img, ns) return false end
function o.gs_image_file_update_texture(img) end
function o.gs_image_file_free(img) if img and img._id then o._obsr_free_image(img._id) img._id = nil end end
-- instance management called from Rust
local function settings_of(json) return o.obs_data_create_from_json(json or "{}") end
function o._obsr_src_types()
  local t = {}
  for id, info in pairs(o._obsr_types) do
    local name = id
    if info.get_name then local ok, n = pcall(info.get_name, info.type_data) if ok and n then name = n end end
    table.insert(t, { id, name, info.type or 0 })
  end
  return t
end
function o._obsr_src_defaults(id)
  local info = o._obsr_types[id]
  local s = o.obs_data_create()
  if info and info.get_defaults then info.get_defaults(s) end
  return o.obs_data_get_json(s)
end
function o._obsr_src_create(id, name, json)
  local info = o._obsr_types[id]
  if not info then return false end
  local s = settings_of(json)
  if info.get_defaults then
    local d = o.obs_data_create() info.get_defaults(d)
    local dj = o.obs_data_get_json(d)
    o.obs_data_apply(d, s) s = d
  end
  local src = o.obs_get_source_by_name and o.obs_get_source_by_name(name) or name
  local data = info.create and info.create(s, src) or {}
  o._obsr_inst[name] = { info = info, data = data, settings = s }
  return true
end
function o._obsr_src_update(name, json)
  local i = o._obsr_inst[name]
  if not i then return end
  local s = settings_of(json)
  if i.info.get_defaults then local d = o.obs_data_create() i.info.get_defaults(d) o.obs_data_apply(d, s) s = d end
  i.settings = s
  if i.info.update then i.info.update(i.data, s) end
end
function o._obsr_src_destroy(name)
  local i = o._obsr_inst[name]
  if not i then return end
  if i.info.destroy then pcall(i.info.destroy, i.data) end
  o._obsr_inst[name] = nil
end
function o._obsr_src_names() local t = {} for n in pairs(o._obsr_inst) do table.insert(t, n) end return t end
function o._obsr_src_tick(name, secs)
  local i = o._obsr_inst[name]
  if i and i.info.video_tick then i.info.video_tick(i.data, secs) end
end
function o._obsr_src_props(name)
  local i = o._obsr_inst[name]
  if i and i.info.get_properties then return i.info.get_properties(i.data) end
  return nil
end
function o._obsr_src_render(name)
  local i = o._obsr_inst[name]
  if not i then return nil end
  local w = i.info.get_width and i.info.get_width(i.data) or 0
  local h = i.info.get_height and i.info.get_height(i.data) or 0
  G.ops, G.stack, G.m, G.color, G.tex, G.effect = {}, {}, {1,0,0,1,0,0}, 0xffffffff, nil, nil
  if i.info.video_render then i.info.video_render(i.data, o.obs_get_base_effect(o.OBS_EFFECT_DEFAULT)) end
  local ops = G.ops
  G.ops = nil
  return { w = w, h = h, ops = ops }
end
"#;

/// obslua functions built on `_obsr_call` (only where not defined natively).
const LUA_PRELUDE: &str = r#"
local o = obslua
local C = o._obsr_call
local function def(n, f) if o[n] == nil then o[n] = f end end
local function info(s) return C("source_info", s) or {} end
for k, v in pairs({OBS_ORDER_MOVE_UP=0, OBS_ORDER_MOVE_DOWN=1, OBS_ORDER_MOVE_TOP=2, OBS_ORDER_MOVE_BOTTOM=3,
  OBS_ALIGN_CENTER=0, OBS_ALIGN_LEFT=1, OBS_ALIGN_RIGHT=2, OBS_ALIGN_TOP=4, OBS_ALIGN_BOTTOM=8,
  OBS_BOUNDS_NONE=0, OBS_BOUNDS_STRETCH=1, OBS_BOUNDS_SCALE_INNER=2, OBS_BOUNDS_SCALE_OUTER=3,
  OBS_BOUNDS_SCALE_TO_WIDTH=4, OBS_BOUNDS_SCALE_TO_HEIGHT=5, OBS_BOUNDS_MAX_ONLY=6,
  OBS_SCALE_DISABLE=0, OBS_SCALE_POINT=1, OBS_SCALE_BICUBIC=2, OBS_SCALE_BILINEAR=3, OBS_SCALE_LANCZOS=4, OBS_SCALE_AREA=5,
  OBS_BLEND_NORMAL=0, OBS_BLEND_ADDITIVE=1, OBS_BLEND_SUBTRACT=2, OBS_BLEND_SCREEN=3, OBS_BLEND_MULTIPLY=4,
  OBS_BLEND_LIGHTEN=5, OBS_BLEND_DARKEN=6,
  OBS_MEDIA_STATE_NONE=0, OBS_MEDIA_STATE_PLAYING=1, OBS_MEDIA_STATE_OPENING=2, OBS_MEDIA_STATE_BUFFERING=3,
  OBS_MEDIA_STATE_PAUSED=4, OBS_MEDIA_STATE_STOPPED=5, OBS_MEDIA_STATE_ENDED=6, OBS_MEDIA_STATE_ERROR=7,
  OBS_MONITORING_TYPE_NONE=0, OBS_MONITORING_TYPE_MONITOR_ONLY=1, OBS_MONITORING_TYPE_MONITOR_AND_OUTPUT=2,
  OBS_SOURCE_TYPE_INPUT=0, OBS_SOURCE_TYPE_FILTER=1, OBS_SOURCE_TYPE_TRANSITION=2, OBS_SOURCE_TYPE_SCENE=3,
  OBS_INVALID_HOTKEY_ID=-1}) do if o[k] == nil then o[k] = v end end
local S, Sc, I = o._obsr_source, o._obsr_scene, o._obsr_item
def("vec2", function() return {x = 0, y = 0} end)
def("obs_sceneitem_crop", function() return {left = 0, top = 0, right = 0, bottom = 0} end)
def("obs_transform_info", function() return {pos = {x=0,y=0}, scale = {x=1,y=1}, bounds = {x=0,y=0}, rot = 0,
  alignment = 5, bounds_type = 0, bounds_alignment = 0, crop_to_bounds = false} end)
def("obs_source_create", function(id, name, settings) return S(C("source_create", id, name, settings or {})) end)
def("obs_source_create_private", o.obs_source_create)
def("obs_source_remove", function(s) C("source_remove", s) end)
def("obs_source_get_uuid", function(s) return info(s).uuid or "" end)
def("obs_get_source_by_uuid", function(u) return S(C("source_by_uuid", u)) end)
def("obs_source_get_width", function(s) local r = C("source_size", s) return r and r[1] or 0 end)
def("obs_source_get_height", function(s) local r = C("source_size", s) return r and r[2] or 0 end)
def("obs_source_get_base_width", o.obs_source_get_width)
def("obs_source_get_base_height", o.obs_source_get_height)
def("obs_source_is_scene", function(s) return info(s).is_scene == true end)
def("obs_source_is_group", function(s) return info(s).is_group == true end)
def("obs_source_get_type", function(s) local i = info(s)
  if i.is_filter then return 1 elseif i.is_scene or i.is_group then return 3 end return 0 end)
def("obs_source_get_flags", function(s) return info(s).flags or 0 end)
def("obs_source_get_audio_mixers", function(s) return info(s).mixers or 0 end)
def("obs_source_set_audio_mixers", function(s, v) C("source_set", s, "mixers", v) end)
def("obs_source_get_balance_value", function(s) return info(s).balance or 0.5 end)
def("obs_source_set_balance_value", function(s, v) C("source_set", s, "balance", v) end)
def("obs_source_get_sync_offset", function(s) return info(s).sync or 0 end)
def("obs_source_set_sync_offset", function(s, v) C("source_set", s, "sync", v) end)
def("obs_source_get_monitoring_type", function(s) return info(s).monitoring_type or 0 end)
def("obs_source_get_monitoring_enabled", function(s) return (info(s).monitoring_type or 0) ~= 0 end)
def("obs_source_set_monitoring_enabled", function(s, v) C("source_set", s, "monitoring_type", v and 2 or 0) end)
def("obs_source_set_monitoring_type", function(s, v) C("source_set", s, "monitoring_type", v) end)
def("obs_source_get_private_settings", function(s) return o._obsr_data(info(s).private_settings or {}) end)
def("obs_source_get_filter_by_name", function(s, f)
  for _, x in ipairs(info(s).filters or {}) do if x == f then return S(o.obs_source_get_name(s) .. "\31" .. f) end end
  return nil end)
def("obs_source_enum_filters", function(s) local r = {}
  for _, x in ipairs(info(s).filters or {}) do r[#r + 1] = S(o.obs_source_get_name(s) .. "\31" .. x) end return r end)
def("obs_source_filter_count", function(s) return #(info(s).filters or {}) end)
def("obs_source_filter_add", function(s, f) C("filter_add", s, f) end)
def("obs_source_filter_remove", function(s, f) local fn = o.obs_source_get_name(f)
  if not fn:find("\31", 1, true) then fn = o.obs_source_get_name(s) .. "\31" .. fn end C("source_remove", fn) end)
def("obs_source_filter_set_order", function(s, f, how) C("filter_set_order", f, how) end)
def("obs_filter_get_parent", function(f) local p = o.obs_source_get_name(f):match("^(.-)\31") return p and S(p) end)
local function media(s, a, v) return C("media", s, a or "", v or 0) or {} end
def("obs_source_media_play_pause", function(s, p) C("media", s, "play_pause", p == true) end)
def("obs_source_media_restart", function(s) media(s, "restart") end)
def("obs_source_media_stop", function(s) media(s, "stop") end)
def("obs_source_media_get_state", function(s) return media(s).state or 0 end)
def("obs_source_media_get_time", function(s) return media(s).time or 0 end)
def("obs_source_media_set_time", function(s, ms) media(s, "set_time", ms) end)
def("obs_source_media_get_duration", function(s) return media(s).duration or 0 end)
-- scenes
def("obs_scene_create", function(name) return Sc(C("source_create", "scene", name, {})) end)
def("obs_scene_add", function(sc, s) local id = C("scene_add", sc, s)
  return id and I(o.obs_source_get_name(o.obs_scene_get_source(sc)), id) or nil end)
local function iset(i, k, v) local p = o._obsr_item_parts(i) C("item_set", p[1], p[2], k, v) end
local function iget(i) local p = o._obsr_item_parts(i) return C("item_get", p[1], p[2]) or {} end
o.obs_sceneitem_remove = function(i) local p = o._obsr_item_parts(i) C("item_remove", p[1], p[2]) end
def("obs_sceneitem_set_order", function(i, how) local p = o._obsr_item_parts(i) C("item_order", p[1], p[2], "move", how) end)
def("obs_sceneitem_set_order_position", function(i, v) local p = o._obsr_item_parts(i) C("item_order", p[1], p[2], "position", v) end)
def("obs_sceneitem_get_order_position", function(i) local p = o._obsr_item_parts(i) return C("item_index", p[1], p[2]) end)
for _, k in ipairs({"alignment", "bounds_type", "bounds_alignment", "scale_filter"}) do
  def("obs_sceneitem_get_" .. k, function(i) return iget(i)[k] or 0 end)
  def("obs_sceneitem_set_" .. k, function(i, v) iset(i, k, v) end)
end
def("obs_sceneitem_get_blending_mode", function(i) return iget(i).blend or 0 end)
def("obs_sceneitem_set_blending_mode", function(i, v) iset(i, "blend", v) end)
def("obs_sceneitem_get_bounds_crop", function(i) return iget(i).crop_to_bounds == true end)
def("obs_sceneitem_set_bounds_crop", function(i, v) iset(i, "crop_to_bounds", v) end)
def("obs_sceneitem_get_bounds", function(i, out) local b = iget(i).bounds or {0, 0} out.x, out.y = b[1], b[2] end)
def("obs_sceneitem_set_bounds", function(i, v) iset(i, "bounds", {v.x, v.y}) end)
def("obs_sceneitem_get_crop", function(i, c) local b = iget(i).crop or {0, 0, 0, 0}
  c.left, c.top, c.right, c.bottom = b[1], b[2], b[3], b[4] end)
def("obs_sceneitem_set_crop", function(i, c) iset(i, "crop", {c.left, c.top, c.right, c.bottom}) end)
def("obs_sceneitem_get_private_settings", function(i) return o._obsr_data(iget(i).private_settings or {}) end)
def("obs_sceneitem_get_info2", function(i, t) local d = iget(i)
  t.pos.x, t.pos.y = d.pos[1], d.pos[2]; t.scale.x, t.scale.y = d.scale[1], d.scale[2]
  t.bounds.x, t.bounds.y = d.bounds[1], d.bounds[2]; t.rot = d.rot
  t.alignment, t.bounds_type, t.bounds_alignment, t.crop_to_bounds = d.alignment, d.bounds_type, d.bounds_alignment, d.crop_to_bounds end)
def("obs_sceneitem_get_info", o.obs_sceneitem_get_info2)
def("obs_sceneitem_set_info2", function(i, t)
  iset(i, "pos", {t.pos.x, t.pos.y}); iset(i, "scale", {t.scale.x, t.scale.y}); iset(i, "bounds", {t.bounds.x, t.bounds.y})
  iset(i, "rot", t.rot); iset(i, "alignment", t.alignment); iset(i, "bounds_type", t.bounds_type)
  iset(i, "bounds_alignment", t.bounds_alignment); iset(i, "crop_to_bounds", t.crop_to_bounds == true) end)
def("obs_sceneitem_set_info", o.obs_sceneitem_set_info2)
-- frontend
def("obs_frontend_get_transitions", function() local r = {} for _, x in ipairs(C("transitions").list) do r[#r + 1] = S(x) end return r end)
def("obs_frontend_get_current_transition", function() return S(C("transitions").current) end)
def("obs_frontend_set_current_transition", function(t) C("set_transition", t) end)
def("obs_frontend_get_transition_duration", function() return C("transitions").duration end)
def("obs_frontend_set_transition_duration", function(ms) C("set_transition_duration", ms) end)
def("obs_frontend_preview_program_trigger_transition", function() C("studio_transition") end)
def("obs_frontend_set_preview_program_mode", function(on) C("set_studio_mode", on == true) end)
def("obs_frontend_set_tbar_position", function(p) C("tbar", p) end)
def("obs_frontend_release_tbar", function() C("release_tbar") end)
def("obs_frontend_get_profiles", function() return C("profiles").list end)
def("obs_frontend_get_current_profile", function() return C("profiles").current end)
def("obs_frontend_set_current_profile", function(n) C("set_profile", n) end)
def("obs_frontend_create_profile", function(n) C("create_profile", n) end)
def("obs_frontend_delete_profile", function(n) C("delete_profile", n) end)
def("obs_frontend_get_scene_collections", function() return C("collections").list end)
def("obs_frontend_get_current_scene_collection", function() return C("collections").current end)
def("obs_frontend_set_current_scene_collection", function(n) C("set_collection", n) end)
def("obs_frontend_add_scene_collection", function(n) C("add_collection", n) return true end)
def("obs_frontend_recording_pause", function(p) C("recording_pause", p == true) end)
def("obs_frontend_recording_paused", function() return C("recording_paused") end)
def("obs_frontend_recording_split_file", function() return C("recording_split") end)
def("obs_frontend_recording_add_chapter", function(n) return C("recording_add_chapter", n) end)
def("obs_frontend_get_last_recording", function() return C("record_output_path") end)
def("obs_frontend_get_last_replay", function() return C("last_replay") end)
def("obs_frontend_start_virtualcam", function() C("virtualcam_set", true) end)
def("obs_frontend_stop_virtualcam", function() C("virtualcam_set", false) end)
def("obs_frontend_virtualcam_active", function() return C("virtualcam_active") end)
def("obs_frontend_take_screenshot", function() C("screenshot") end)
def("obs_frontend_take_source_screenshot", function(s) C("screenshot", s) end)
def("obs_frontend_open_source_properties", function(s) C("open_properties", s) end)
def("obs_frontend_open_source_filters", function(s) C("open_filters", s) end)
def("obs_frontend_open_source_interaction", function(s) C("open_interaction", s) end)
def("obs_frontend_open_projector", function(t, m, g, n) C("open_projector", t, m, g, n) end)
def("obs_hotkey_unregister", function() end)
def("obs_hotkey_save", function(id) return o._obsr_array(C("hotkey_get", id) or {}) end)
def("obs_hotkey_load", function(id, a) C("hotkey_set", id, a or {}) end)
"#;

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

    o.set(
        "obs_data_apply",
        lua.create_function(|_, (t, src): (mlua::UserDataRef<Data>, mlua::UserDataRef<Data>)| {
            let add = src.0.borrow().clone();
            let mut d = t.0.borrow_mut();
            for (k, v) in add {
                d.insert(k, v);
            }
            Ok(())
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

    // generic bridge to scripting_api::dispatch / FrontendHost::call
    o.set(
        "_obsr_call",
        lua.create_function(|lua, (name, args): (String, mlua::Variadic<LValue>)| {
            let a: Vec<Value> = args.iter().map(lua_to_json).collect();
            let host = ctx(lua).host.clone();
            let r = crate::scripting_api::dispatch(&*host, &name, &a);
            json_to_lua(lua, &r)
        })?,
    )?;
    o.set(
        "_obsr_source",
        lua.create_function(|_, n: Option<String>| Ok(n.map(SourceH)))?,
    )?;
    o.set(
        "_obsr_scene",
        lua.create_function(|_, n: Option<String>| Ok(n.map(SceneH)))?,
    )?;
    o.set(
        "_obsr_item",
        lua.create_function(|_, (sc, id): (String, i64)| Ok(ItemH(sc, id)))?,
    )?;
    o.set(
        "_obsr_data",
        lua.create_function(|lua, v: LValue| {
            let m = match lua_to_json(&v) {
                Value::Object(m) => m,
                _ => Map::new(),
            };
            let _ = lua;
            Ok(Data(Rc::new(RefCell::new(m))))
        })?,
    )?;
    o.set(
        "_obsr_item_parts",
        lua.create_function(|lua, i: mlua::UserDataRef<ItemH>| {
            let t = lua.create_table()?;
            t.set(1, i.0.clone())?;
            t.set(2, i.1)?;
            Ok(t)
        })?,
    )?;
    o.set(
        "_obsr_array",
        lua.create_function(|_, v: LValue| {
            let a = match lua_to_json(&v) {
                Value::Array(a) => a,
                _ => Vec::new(),
            };
            Ok(DataArray(Rc::new(RefCell::new(a))))
        })?,
    )?;
    o.set(
        "obs_hotkey_register_frontend",
        lua.create_function(|lua, (name, desc, f): (String, String, Function)| {
            let k = lua.create_registry_value(f)?;
            let c = ctx(lua);
            c.hotkeys.borrow_mut().retain(|(n, _)| *n != name);
            c.hotkeys.borrow_mut().push((name.clone(), k));
            let host = c.host.clone();
            drop(c);
            crate::scripting_api::dispatch(
                &*host,
                "hotkey_register",
                &[
                    Value::from(name.clone()),
                    Value::from(name.clone()),
                    Value::from(desc),
                ],
            );
            Ok(name)
        })?,
    )?;
    o.set(
        "_obsr_load_image",
        lua.create_function(|_, path: String| {
            Ok(match crate::script_gfx::load_image(&path) {
                Some((i, w, h)) => (Some(i), Some(w), Some(h)),
                None => (None, None, None),
            })
        })?,
    )?;
    o.set(
        "_obsr_free_image",
        lua.create_function(|_, id: i64| {
            crate::script_gfx::free_image(id);
            Ok(())
        })?,
    )?;
    g.set("obslua", o)?;
    lua.load(LUA_PRELUDE).set_name("obsr_prelude").exec()?;
    lua.load(LUA_SOURCES).set_name("obsr_sources").exec()?;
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
            hotkeys: RefCell::new(Vec::new()),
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

    fn o_fn(&self, name: &str) -> Option<Function> {
        self.lua
            .globals()
            .get::<mlua::Table>("obslua")
            .ok()?
            .get::<Function>(name)
            .ok()
    }

    /// Source types registered with obs_register_source: (id, display name, type).
    pub fn source_types(&self) -> Vec<(String, String, i64)> {
        let Some(f) = self.o_fn("_obsr_src_types") else { return Vec::new() };
        match f.call::<LValue>(()) {
            Ok(v) => lua_to_json(&v)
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
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    /// Instances this script currently runs.
    pub fn source_instances(&self) -> Vec<String> {
        self.o_fn("_obsr_src_names")
            .and_then(|f| f.call::<LValue>(()).ok())
            .map(|v| {
                lua_to_json(&v)
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                    .unwrap_or_default()
            })
            .unwrap_or_default()
    }

    pub fn source_defaults(&self, id: &str) -> Map<String, Value> {
        self.o_fn("_obsr_src_defaults")
            .and_then(|f| f.call::<String>(id).ok())
            .and_then(|j| serde_json::from_str::<Value>(&j).ok())
            .and_then(|v| v.as_object().cloned())
            .map(|mut m| {
                // flatten obs_data defaults into plain values
                if let Some(Value::Object(d)) = m.remove("\u{1}defaults") {
                    for (k, v) in d {
                        m.entry(k).or_insert(v);
                    }
                }
                m
            })
            .unwrap_or_default()
    }

    fn src_call(&mut self, f: &str, args: impl mlua::IntoLuaMulti) -> Option<LValue> {
        let func = self.o_fn(f)?;
        match func.call::<LValue>(args) {
            Ok(v) => Some(v),
            Err(e) => {
                self.error = Some(e.to_string());
                None
            }
        }
    }

    pub fn source_create(&mut self, id: &str, name: &str, settings: &Map<String, Value>) {
        let j = Value::Object(settings.clone()).to_string();
        self.src_call("_obsr_src_create", (id.to_string(), name.to_string(), j));
    }
    pub fn source_update(&mut self, name: &str, settings: &Map<String, Value>) {
        let j = Value::Object(settings.clone()).to_string();
        self.src_call("_obsr_src_update", (name.to_string(), j));
    }
    pub fn source_destroy(&mut self, name: &str) {
        self.src_call("_obsr_src_destroy", name.to_string());
    }
    pub fn source_tick(&mut self, name: &str, seconds: f64) {
        self.src_call("_obsr_src_tick", (name.to_string(), seconds));
    }
    /// get_properties of an instance.
    pub fn source_properties(&mut self, name: &str) -> Vec<Prop> {
        let Some(f) = self.o_fn("_obsr_src_props") else { return Vec::new() };
        f.call::<mlua::AnyUserData>(name.to_string())
            .ok()
            .and_then(|u| u.borrow::<Props>().ok().map(|p| p.0.borrow().props.clone()))
            .unwrap_or_default()
    }
    /// video_render recorded: (width, height, draw ops for script_gfx::rasterize).
    pub fn source_render(&mut self, name: &str) -> Option<(u32, u32, Vec<Value>)> {
        let v = lua_to_json(&self.src_call("_obsr_src_render", name.to_string())?);
        let w = v["w"].as_f64()? as u32;
        let h = v["h"].as_f64()? as u32;
        let ops = match &v["ops"] {
            Value::Array(a) => a.clone(),
            Value::Object(m) => {
                // lua_to_json turns sparse/empty tables into objects
                let mut k: Vec<(usize, Value)> = m
                    .iter()
                    .filter_map(|(k, v)| Some((k.parse().ok()?, v.clone())))
                    .collect();
                k.sort_by_key(|x| x.0);
                k.into_iter().map(|x| x.1).collect()
            }
            _ => Vec::new(),
        };
        Some((w, h, ops))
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

    /// A script-registered hotkey (obs_hotkey_register_frontend) fired.
    pub fn hotkey(&mut self, name: &str, pressed: bool) {
        let f = {
            let c = ctx(&self.lua);
            let v = c.hotkeys.borrow();
            v.iter()
                .find(|(n, _)| n == name)
                .and_then(|(_, k)| self.lua.registry_value::<Function>(k).ok())
        };
        if let Some(f) = f {
            if let Err(e) = f.call::<()>(pressed) {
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
    fn lua_extended_api() {
        let c = Arc::new(Mutex::new(SceneCollection::new_default("t")));
        let host = Rc::new(Host {
            c: c.clone(),
            log: RefCell::new(Vec::new()),
        });
        let code = r#"
local obs = obslua
hit = 0
function script_load(s)
  local src = obs.obs_source_create("color_source_v3", "Col", nil, nil)
  local f = obs.obs_source_create_private("color_filter", "CF", nil)
  obs.obs_source_filter_add(src, f)
  local sc = obs.obs_scene_from_source(obs.obs_frontend_get_current_scene())
  local it = obs.obs_scene_add(sc, src)
  obs.obs_sceneitem_set_alignment(it, obs.OBS_ALIGN_LEFT + obs.OBS_ALIGN_TOP)
  obs.obs_sceneitem_set_bounds_type(it, obs.OBS_BOUNDS_SCALE_INNER)
  local c = obs.obs_sceneitem_crop()
  c.left = 7
  obs.obs_sceneitem_set_crop(it, c)
  assert(obs.obs_sceneitem_get_alignment(it) == 5)
  assert(obs.obs_source_filter_count(src) == 1)
  assert(obs.obs_source_get_name(obs.obs_source_get_filter_by_name(src, "CF")) ~= nil)
  obs.obs_frontend_set_transition_duration(450)
  assert(obs.obs_frontend_get_transition_duration() == 450)
  obs.obs_hotkey_register_frontend("my.hk", "My hotkey", function(p) if p then hit = hit + 1 end end)
end
function script_tick() print("hit", hit) end
"#;
        let mut s = Script::from_source("x.lua", code, Map::new(), host);
        assert_eq!(s.error, None);
        {
            let g = c.lock();
            let sc = g.scene(&g.current_program_scene).unwrap();
            let it = sc.items.iter().find(|i| i.source == "Col").unwrap();
            assert_eq!(it.align.0, 5);
            assert_eq!(it.crop.left, 7);
            assert_eq!(g.source("Col").unwrap().filters.len(), 1);
            assert!(g.source("CF").is_none());
        }
        s.hotkey("my.hk", true);
        s.hotkey("my.hk", false);
        s.tick(0.0);
        assert_eq!(s.take_log(), vec!["hit\t1".to_string()]);
    }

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

#[cfg(test)]
mod source_tests {
    use super::*;

    struct H(parking_lot::Mutex<SceneCollection>);
    impl FrontendHost for H {
        fn collection(&self) -> parking_lot::MutexGuard<'_, SceneCollection> {
            self.0.lock()
        }
        fn output_active(&self, _: &str) -> bool {
            false
        }
        fn output_set(&self, _: &str, _: bool) {}
        fn replay_save(&self) {}
        fn set_program_scene(&self, _: &str) {}
        fn studio_mode(&self) -> bool {
            false
        }
    }

    #[test]
    fn lua_register_source_renders() {
        let code = r#"
obs = obslua
local info = { id = "box_src", type = obs.OBS_SOURCE_TYPE_INPUT, output_flags = obs.OBS_SOURCE_VIDEO }
info.get_name = function() return "Box" end
info.create = function(settings, source) return { w = obs.obs_data_get_int(settings, "w") } end
info.get_defaults = function(s) obs.obs_data_set_default_int(s, "w", 4) end
info.update = function(d, s) d.w = obs.obs_data_get_int(s, "w") end
info.get_width = function(d) return d.w end
info.get_height = function(d) return 2 end
info.video_render = function(d, effect)
  local solid = obs.obs_get_base_effect(obs.OBS_EFFECT_SOLID)
  local color = obs.gs_effect_get_param_by_name(solid, "color")
  obs.gs_effect_set_color(color, 0xff00ff00)
  while obs.gs_effect_loop(solid, "Solid") do
    obs.gs_matrix_push()
    obs.gs_matrix_translate3f(1, 0, 0)
    obs.gs_draw_sprite(nil, 0, 2, 2)
    obs.gs_matrix_pop()
  end
end
obs.obs_register_source(info)
"#;
        let dir = std::env::temp_dir().join("obsr_src_test.lua");
        std::fs::write(&dir, code).unwrap();
        let host = Rc::new(H(parking_lot::Mutex::new(SceneCollection::new_default("t"))));
        let mut s = Script::load(dir.to_str().unwrap(), Map::new(), host);
        assert!(s.error.is_none(), "{:?}", s.error);
        let t = s.source_types();
        assert_eq!(t, vec![("box_src".into(), "Box".into(), 0)]);
        assert_eq!(s.source_defaults("box_src")["w"], 4);
        s.source_create("box_src", "B1", &Map::new());
        let (w, h, ops) = s.source_render("B1").unwrap();
        assert_eq!((w, h, ops.len()), (4, 2, 1));
        let px = crate::script_gfx::rasterize(w, h, &ops, &Default::default());
        assert_eq!(&px[4..8], &[0, 255, 0, 255]);
        assert_eq!(&px[0..4], &[0, 0, 0, 0]);
        let mut m = Map::new();
        m.insert("w".into(), 8.into());
        s.source_update("B1", &m);
        assert_eq!(s.source_render("B1").unwrap().0, 8);
        assert_eq!(s.source_instances(), vec!["B1".to_string()]);
        s.source_destroy("B1");
        assert!(s.source_instances().is_empty());
    }
}
