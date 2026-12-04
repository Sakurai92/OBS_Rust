//! Scene compositor and output conversion on D3D11.
//! Port (by behaviour) of libobs/obs-video.c render_main_texture /
//! render_convert_texture / stage_output_texture, plus scene item drawing
//! from obs-scene.c.
//!
//! MEMORY: GPU->CPU readback surfaces (NV12, double buffered like libobs'
//! NUM_TEXTURES) are created only while a raw consumer is active, and dropped
//! when it stops. The preview is downscaled on the GPU before readback.

use crate::d3d::{compile, Device};
use obsr_core::math::Affine2;
use obsr_core::scene::{BlendType, Crop, ScaleFilter};
use std::collections::HashMap;
use windows::core::Result;
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const SHADERS: &str = r#"
cbuffer Item : register(b0) {
    float4 xform0;   // a, b, c, d
    float4 xform1;   // tx, ty, quad_w, quad_h
    float4 uvrect;   // u0, v0, u1, v1
    float4 canvas;   // canvas_w, canvas_h, mode, opacity
    float4 color;    // solid color (mode 1)
    // video filter effect (obsr_core::video_filters::VideoEffect)
    float4 m0; float4 m1; float4 m2; float4 m3;
    float4 fx0;      // gamma, key mode, similarity, smoothness
    float4 fx1;      // spill, key opacity, sharpness, enabled
    float4 keyc;     // chroma: CbCr in xy / color key: rgb
    float4 luma;     // min, max, min smooth, max smooth
    float4 scroll;   // uv offset xy, texel size zw
    float4 lumap;    // luma wipe: enabled, time, softness, invert
    float4 maskp;    // mask: enabled, kind (0 alpha / 1 color), clut enabled, clut amount
    float4 maskc;    // mask color (color mask) rgba
    float4 misc;     // x: force opaque, y: deinterlace mode, z: field (0 top / 1 bottom)
};
Texture2D tex : register(t0);
Texture2D lumatex : register(t1);
SamplerState samp : register(s0);
Texture2D masktex : register(t2);
Texture2D cluttex : register(t3);

// OBS 512x512 png LUT: 64 levels, 8x8 tiles of 64x64 (blue selects the tile)
float3 clut_lookup(float3 rgb) {
    float b = saturate(rgb.b) * 63.0;
    float b0 = floor(b), b1 = min(b0 + 1.0, 63.0);
    float2 inner = (saturate(rgb.rg) * 63.0 + 0.5) / 512.0;
    float2 t0 = float2(fmod(b0, 8.0), floor(b0 / 8.0)) / 8.0 + inner;
    float2 t1 = float2(fmod(b1, 8.0), floor(b1 / 8.0)) / 8.0 + inner;
    return lerp(cluttex.SampleLevel(samp, t0, 0).rgb, cluttex.SampleLevel(samp, t1, 0).rgb, b - b0);
}

// Port of libobs/data/deinterlace_*.effect (discard / retro / blend /
// linear; yadif uses the linear spatial interpolation).
float4 deint(float2 uv) {
    uint w, h;
    tex.GetDimensions(w, h);
    float th = 1.0 / h;
    float row = floor(uv.y * h);
    float field = misc.z;
    int mode = (int)(misc.y + 0.5);
    bool in_field = fmod(row, 2.0) == field;
    float2 here = float2(uv.x, (row + 0.5) * th);
    if (mode == 1 || mode == 2) {
        float r = in_field ? row : row - 1.0 + 2.0 * field;
        return tex.Sample(samp, float2(uv.x, (clamp(r, 0.0, h - 1.0) + 0.5) * th));
    }
    if (mode == 3 || mode == 4) {
        float4 a = tex.Sample(samp, here);
        float4 b = tex.Sample(samp, here + float2(0, in_field ? th : -th));
        return (a + b) * 0.5;
    }
    if (in_field)
        return tex.Sample(samp, here);
    return (tex.Sample(samp, here - float2(0, th)) + tex.Sample(samp, here + float2(0, th))) * 0.5;
}

struct VOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; };

VOut vs_item(uint id : SV_VertexID) {
    float2 c = float2(id & 1, id >> 1);
    float2 p = c * xform1.zw;
    float2 w = float2(p.x * xform0.x + p.y * xform0.z + xform1.x,
                      p.x * xform0.y + p.y * xform0.w + xform1.y);
    VOut o;
    o.pos = float4(w.x / canvas.x * 2.0 - 1.0, 1.0 - w.y / canvas.y * 2.0, 0.0, 1.0);
    o.uv = lerp(uvrect.xy, uvrect.zw, c);
    return o;
}

float2 cbcr(float3 c) {
    return float2(dot(c, float3(-0.100644, -0.338572, 0.439216)) + 0.501961,
                  dot(c, float3(0.439216, -0.398942, -0.040274)) + 0.501961);
}

// Port of color_correction / chroma_key / color_key / luma_key / sharpness
// shaders from obs-filters, applied in one pass.
float4 apply_fx(float4 c, float2 uv, bool textured) {
    if (textured && fx1.z != 0.0) {
        float2 t = scroll.zw;
        float3 n = tex.Sample(samp, uv + float2(0, -t.y)).rgb + tex.Sample(samp, uv + float2(0, t.y)).rgb
                 + tex.Sample(samp, uv + float2(-t.x, 0)).rgb + tex.Sample(samp, uv + float2(t.x, 0)).rgb;
        c.rgb = c.rgb + (c.rgb * 4.0 - n) * fx1.z;
    }
    c.rgb = pow(max(c.rgb, 0.0), fx0.x);
    float a = c.a;
    float4 v = float4(c.rgb, 1.0);
    c = float4(dot(m0, v), dot(m1, v), dot(m2, v), m3.w * a);
    if (fx0.y > 0.5 && fx0.y < 1.5) {
        float2 k = cbcr(c.rgb);
        float base = distance(k, keyc.xy) - fx0.z;
        float full = pow(saturate(base / max(fx0.w, 0.0001)), 1.5);
        float spill = pow(saturate(base / max(fx1.x, 0.0001)), 1.5);
        c.a *= full * fx1.y;
        float grey = dot(c.rgb, float3(0.2126, 0.7152, 0.0722));
        c.rgb = grey + (c.rgb - grey) * spill;
    } else if (fx0.y > 1.5 && fx0.y < 2.5) {
        float d = distance(c.rgb, keyc.rgb);
        c.a *= saturate((d - fx0.z) / max(fx0.w, 0.0001)) * fx1.y;
    } else if (fx0.y > 2.5) {
        float l = dot(c.rgb, float3(0.2126, 0.7152, 0.0722));
        float lo = luma.z > 0.0 ? smoothstep(luma.x - luma.z, luma.x, l) : step(luma.x, l);
        float hi = luma.w > 0.0 ? 1.0 - smoothstep(luma.y, luma.y + luma.w, l) : step(l, luma.y);
        c.a *= lo * hi;
    }
    return c;
}

float4 ps_item(VOut i) : SV_Target {
    bool textured = canvas.z < 0.5;
    float2 uv = i.uv;
    if (textured && any(scroll.xy != 0.0)) {
        float2 size = uvrect.zw - uvrect.xy;
        uv = uvrect.xy + frac((uv - uvrect.xy) / size + scroll.xy) * size;
    }
    float4 c = textured ? (misc.y > 0.5 ? deint(uv) : tex.Sample(samp, uv)) : color;
    if (textured && misc.x > 0.5)
        c.a = 1.0;
    if (fx1.w > 0.5)
        c = apply_fx(c, uv, textured);
    if (maskp.z > 0.5)
        c.rgb = lerp(c.rgb, clut_lookup(c.rgb), maskp.w);
    if (maskp.x > 0.5) {
        float2 muv = (i.uv - uvrect.xy) / max(uvrect.zw - uvrect.xy, 0.00001);
        float4 m = masktex.Sample(samp, muv);
        if (maskp.y < 0.5) c.a *= m.a;
        else { c.rgb *= m.rgb * maskc.rgb; c.a *= maskc.a; }
    }
    if (lumap.x > 0.5) {
        float l = lumatex.Sample(samp, i.pos.xy / canvas.xy).r;
        if (lumap.w > 0.5) l = 1.0 - l;
        float t = lumap.y, soft = max(lumap.z, 0.0001);
        c.a *= l <= t - soft ? 1.0 : (l >= t ? 0.0 : (t - l) / soft);
    }
    c.a *= canvas.w;
    return c;
}

VOut vs_full(uint id : SV_VertexID) {
    float2 c = float2(id & 1, id >> 1);
    VOut o;
    o.pos = float4(c.x * 2.0 - 1.0, 1.0 - c.y * 2.0, 0.0, 1.0);
    o.uv = c;
    return o;
}

float4 ps_copy(VOut i) : SV_Target { return float4(tex.Sample(samp, i.uv).rgb, 1.0); }

// BT.709 limited range (OBS default "Rec. 709" / "Partial")
float ps_y(VOut i) : SV_Target {
    float3 rgb = tex.Sample(samp, i.uv).rgb;
    return dot(rgb, float3(0.2126, 0.7152, 0.0722)) * (219.0 / 255.0) + (16.0 / 255.0);
}
float2 ps_uv(VOut i) : SV_Target {
    float3 rgb = tex.Sample(samp, i.uv).rgb;
    float u = dot(rgb, float3(-0.1146, -0.3854, 0.5));
    float v = dot(rgb, float3(0.5, -0.4542, -0.0458));
    return float2(u, v) * (224.0 / 255.0) + (128.0 / 255.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ItemCb {
    xform0: [f32; 4],
    xform1: [f32; 4],
    uvrect: [f32; 4],
    canvas: [f32; 4],
    color: [f32; 4],
    m: [[f32; 4]; 4],
    fx0: [f32; 4],
    fx1: [f32; 4],
    keyc: [f32; 4],
    luma: [f32; 4],
    scroll: [f32; 4],
    lumap: [f32; 4],
    maskp: [f32; 4],
    maskc: [f32; 4],
    misc: [f32; 4],
}

/// One filter pass (obs_source_process_filter): rendered into its own
/// texture at the source size before the item is drawn.
#[derive(Clone, Copy)]
pub struct Pass<'a> {
    pub effect: &'a obsr_core::video_filters::VideoEffect,
    pub mask: Option<(&'a ID3D11Texture2D, u8, [f32; 4])>,
    pub clut: Option<(&'a ID3D11Texture2D, f32)>,
}

/// What to draw for one scene item.
pub enum DrawSource<'a> {
    Texture {
        texture: &'a ID3D11Texture2D,
        width: u32,
        height: u32,
    },
    Color {
        rgba: [f32; 4],
        width: u32,
        height: u32,
    },
}

pub struct DrawItem<'a> {
    pub source: DrawSource<'a>,
    pub transform: Affine2,
    pub crop: Crop,
    pub filter: ScaleFilter,
    pub blend: BlendType,
    pub opacity: f32,
    /// Deinterlace (mode 1..=8 as in OBS, bottom field first)
    pub deinterlace: Option<(u8, bool)>,
    /// Filter passes, in order (each renders into an intermediate texture).
    pub passes: Vec<Pass<'a>>,
    /// Cache key for the pass textures (source name).
    pub key: &'a str,
    /// Filter chain effect (None = no shader work).
    pub effect: Option<&'a obsr_core::video_filters::VideoEffect>,
    /// Seconds since start, for animated filters (scroll).
    pub time: f64,
    /// Luma wipe mask: (luma texture, time, softness, invert).
    pub luma: Option<(&'a ID3D11Texture2D, f32, f32, bool)>,
    /// Image mask: (texture, kind 0 alpha / 1 color, color).
    pub mask: Option<(&'a ID3D11Texture2D, u8, [f32; 4])>,
    /// Apply LUT: (texture, amount).
    pub clut: Option<(&'a ID3D11Texture2D, f32)>,
}

struct Target {
    tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
    w: u32,
    h: u32,
}

impl Target {
    fn new(dev: &Device, w: u32, h: u32, fmt: DXGI_FORMAT) -> Result<Self> {
        let tex = dev.texture(
            w,
            h,
            fmt,
            D3D11_BIND_FLAG(D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0),
        )?;
        Ok(Self {
            rtv: dev.rtv(&tex)?,
            srv: dev.srv(&tex)?,
            tex,
            w,
            h,
        })
    }
}

struct Readback {
    y: [ID3D11Texture2D; 2],
    uv: [ID3D11Texture2D; 2],
    cur: usize,
    primed: bool,
}

pub struct Compositor {
    dev: Device,
    vs_item: ID3D11VertexShader,
    ps_item: ID3D11PixelShader,
    vs_full: ID3D11VertexShader,
    ps_copy: ID3D11PixelShader,
    ps_y: ID3D11PixelShader,
    ps_uv: ID3D11PixelShader,
    cb: ID3D11Buffer,
    linear: ID3D11SamplerState,
    point: ID3D11SamplerState,
    blends: HashMap<u8, ID3D11BlendState>,
    no_blend: ID3D11BlendState,
    raster: ID3D11RasterizerState,
    srv_cache: HashMap<usize, (ID3D11Texture2D, ID3D11ShaderResourceView)>,
    pub canvas: (u32, u32),
    pub output: (u32, u32),
    canvas_rt: Target,
    out_y: Target,
    out_uv: Target,
    readback: Option<Readback>,
    preview_rt: Option<Target>,
    preview_stage: Option<ID3D11Texture2D>,
    /// Multiview thumbnails use their own (small) target so the preview
    /// target is not re-created every frame.
    thumb_rt: Option<Target>,
    thumb_stage: Option<ID3D11Texture2D>,
    /// filter pass targets by (source, pass index); dropped when unused
    pass_rts: HashMap<(String, usize), (Target, bool)>,
}

impl Compositor {
    pub fn new(dev: &Device, canvas: (u32, u32), output: (u32, u32)) -> Result<Self> {
        let d = &dev.device;
        let mk_vs = |e: &str| -> Result<ID3D11VertexShader> {
            let code = compile(SHADERS, e, "vs_5_0")?;
            let mut s = None;
            unsafe { d.CreateVertexShader(&code, None, Some(&mut s))? };
            Ok(s.unwrap())
        };
        let mk_ps = |e: &str| -> Result<ID3D11PixelShader> {
            let code = compile(SHADERS, e, "ps_5_0")?;
            let mut s = None;
            unsafe { d.CreatePixelShader(&code, None, Some(&mut s))? };
            Ok(s.unwrap())
        };
        let mut cb = None;
        unsafe {
            d.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: std::mem::size_of::<ItemCb>() as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut cb),
            )?
        };
        let sampler = |f: D3D11_FILTER| -> Result<ID3D11SamplerState> {
            let mut s = None;
            unsafe {
                d.CreateSamplerState(
                    &D3D11_SAMPLER_DESC {
                        Filter: f,
                        AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                        AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                        AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                        MaxLOD: f32::MAX,
                        ..Default::default()
                    },
                    Some(&mut s),
                )?
            };
            Ok(s.unwrap())
        };
        let mut raster = None;
        unsafe {
            d.CreateRasterizerState(
                &D3D11_RASTERIZER_DESC {
                    FillMode: D3D11_FILL_SOLID,
                    CullMode: D3D11_CULL_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                Some(&mut raster),
            )?
        };
        let no_blend = make_blend(d, None)?;
        Ok(Self {
            vs_item: mk_vs("vs_item")?,
            ps_item: mk_ps("ps_item")?,
            vs_full: mk_vs("vs_full")?,
            ps_copy: mk_ps("ps_copy")?,
            ps_y: mk_ps("ps_y")?,
            ps_uv: mk_ps("ps_uv")?,
            cb: cb.unwrap(),
            linear: sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR)?,
            point: sampler(D3D11_FILTER_MIN_MAG_MIP_POINT)?,
            blends: HashMap::new(),
            no_blend,
            raster: raster.unwrap(),
            srv_cache: HashMap::new(),
            canvas,
            output,
            canvas_rt: Target::new(dev, canvas.0, canvas.1, DXGI_FORMAT_B8G8R8A8_UNORM)?,
            out_y: Target::new(dev, output.0, output.1, DXGI_FORMAT_R8_UNORM)?,
            out_uv: Target::new(
                dev,
                output.0.div_ceil(2),
                output.1.div_ceil(2),
                DXGI_FORMAT_R8G8_UNORM,
            )?,
            readback: None,
            preview_rt: None,
            preview_stage: None,
            thumb_rt: None,
            pass_rts: HashMap::new(),
            thumb_stage: None,
            dev: dev.clone(),
        })
    }

    fn srv_for(&mut self, t: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
        use windows::core::Interface;
        let key = t.as_raw() as usize;
        if let Some((_, s)) = self.srv_cache.get(&key) {
            return Ok(s.clone());
        }
        let s = self.dev.srv(t)?;
        self.srv_cache.insert(key, (t.clone(), s.clone()));
        Ok(s)
    }

    /// Drop cached views for textures that are no longer used.
    pub fn trim_cache(&mut self, live: &[ID3D11Texture2D]) {
        use windows::core::Interface;
        let keep: Vec<usize> = live.iter().map(|t| t.as_raw() as usize).collect();
        self.srv_cache.retain(|k, _| keep.contains(k));
    }

    fn blend_state(&mut self, b: BlendType) -> Result<ID3D11BlendState> {
        let key = b as u8;
        if let Some(s) = self.blends.get(&key) {
            return Ok(s.clone());
        }
        let s = make_blend(&self.dev.device, Some(b))?;
        self.blends.insert(key, s.clone());
        Ok(s)
    }

    fn set_target(&self, rtv: &ID3D11RenderTargetView, w: u32, h: u32) {
        let ctx = &self.dev.context;
        unsafe {
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            ctx.RSSetState(&self.raster);
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.IASetInputLayout(None);
        }
    }

    /// render_main_texture: draw scene items bottom-to-top onto the canvas.
    pub fn render_scene(&mut self, items: &[DrawItem]) -> Result<()> {
        for v in self.pass_rts.values_mut() {
            v.1 = false;
        }
        let ctx = self.dev.context.clone();
        let rtv = self.canvas_rt.rtv.clone();
        unsafe { ctx.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 1.0]) };
        self.begin_items(&rtv, self.canvas);
        for it in items {
            if !it.passes.is_empty() {
                if let DrawSource::Texture {
                    texture,
                    width,
                    height,
                } = &it.source
                {
                    let out = self.run_passes(it, texture, *width, *height)?;
                    self.begin_items(&rtv, self.canvas);
                    let item = DrawItem {
                        source: DrawSource::Texture {
                            texture: &out,
                            width: *width,
                            height: *height,
                        },
                        passes: Vec::new(),
                        mask: None,
                        clut: None,
                        deinterlace: None,
                        ..*it
                    };
                    self.draw_item(&item, self.canvas, None)?;
                    continue;
                }
            }
            self.draw_item(it, self.canvas, None)?;
        }
        unsafe { ctx.PSSetShaderResources(0, Some(&[None, None, None, None])) };
        self.pass_rts.retain(|_, v| v.1); // MEMORY: free textures of removed sources
        Ok(())
    }

    fn begin_items(&self, rtv: &ID3D11RenderTargetView, size: (u32, u32)) {
        let ctx = &self.dev.context;
        self.set_target(rtv, size.0, size.1);
        unsafe {
            ctx.VSSetShader(&self.vs_item, None);
            ctx.PSSetShader(&self.ps_item, None);
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
        }
    }

    /// Render the filter chain: source -> pass 0 -> pass 1 ... at the
    /// source size; returns the last pass' texture.
    fn run_passes(
        &mut self,
        it: &DrawItem,
        src: &ID3D11Texture2D,
        w: u32,
        h: u32,
    ) -> Result<ID3D11Texture2D> {
        let (tw, th, _) = crate::d3d::texture_size(src);
        let mut cur = src.clone();
        let mut cur_size = (tw, th);
        for (i, p) in it.passes.iter().enumerate() {
            let key = (it.key.to_string(), i);
            let ok = self
                .pass_rts
                .get(&key)
                .map(|(t, _)| t.w == w && t.h == h)
                .unwrap_or(false);
            if !ok {
                let t = Target::new(&self.dev, w, h, DXGI_FORMAT_R8G8B8A8_UNORM)?;
                self.pass_rts.insert(key.clone(), (t, true));
            }
            let (rtv, out) = {
                let e = self.pass_rts.get_mut(&key).unwrap();
                e.1 = true;
                (e.0.rtv.clone(), e.0.tex.clone())
            };
            unsafe {
                self.dev
                    .context
                    .ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 0.0])
            };
            self.begin_items(&rtv, (w, h));
            // the first pass samples the (possibly larger) source texture
            let sx = if i == 0 {
                w as f32 / cur_size.0.max(1) as f32
            } else {
                1.0
            };
            let _ = sx;
            let item = DrawItem {
                source: DrawSource::Texture {
                    texture: &cur,
                    width: w,
                    height: h,
                },
                transform: obsr_core::Affine2::IDENTITY,
                crop: Crop::default(),
                filter: it.filter,
                blend: BlendType::Normal,
                opacity: 1.0,
                passes: Vec::new(),
                key: it.key,
                effect: Some(p.effect),
                time: it.time,
                luma: None,
                mask: p.mask,
                clut: p.clut,
                deinterlace: if i == 0 { it.deinterlace } else { None },
            };
            let nb = self.no_blend.clone();
            self.draw_item(&item, (w, h), Some(nb))?;
            unsafe {
                self.dev
                    .context
                    .PSSetShaderResources(0, Some(&[None, None, None, None]))
            };
            cur = out;
            cur_size = (w, h);
        }
        Ok(cur)
    }

    fn draw_item(
        &mut self,
        it: &DrawItem,
        canvas: (u32, u32),
        blend_override: Option<ID3D11BlendState>,
    ) -> Result<()> {
        let ctx = self.dev.context.clone();
        let (w, h, srv, mode, color) = match &it.source {
            DrawSource::Texture {
                texture,
                width,
                height,
            } => (*width, *height, Some(self.srv_for(texture)?), 0.0, [0.0; 4]),
            DrawSource::Color {
                rgba,
                width,
                height,
            } => (*width, *height, None, 1.0, *rgba),
        };
        if w == 0 || h == 0 {
            return Ok(());
        }
        // texture-space crop -> uv rect; quad size is the cropped size
        let c = it.crop;
        let qw = w.saturating_sub(c.left + c.right).max(1);
        let qh = h.saturating_sub(c.top + c.bottom).max(1);
        let (tw, th) = match &it.source {
            DrawSource::Texture { texture, .. } => {
                let (a, b, _) = crate::d3d::texture_size(texture);
                (a as f32, b as f32)
            }
            _ => (w as f32, h as f32),
        };
        let t = it.transform;
        let cbd = ItemCb {
            xform0: [t.a, t.b, t.c, t.d],
            xform1: [t.tx, t.ty, qw as f32, qh as f32],
            uvrect: [
                c.left as f32 / tw,
                c.top as f32 / th,
                (c.left + qw) as f32 / tw,
                (c.top + qh) as f32 / th,
            ],
            canvas: [canvas.0 as f32, canvas.1 as f32, mode, it.opacity],
            color,
            ..Default::default()
        };
        let mut cbd = cbd;
        if let Some((m, bottom)) = it.deinterlace {
            // 2x modes alternate the field every frame
            let second = m % 2 == 0 && m > 2 && (it.time * 60.0) as i64 % 2 == 1;
            cbd.misc[1] = m as f32;
            cbd.misc[2] = (bottom ^ second) as i32 as f32;
        }
        if let Some(e) = it.effect {
            use obsr_core::video_filters::KeyMode;
            cbd.m = e.matrix;
            let km = match e.key {
                KeyMode::None => 0.0,
                KeyMode::Chroma => 1.0,
                KeyMode::Color => 2.0,
                KeyMode::Luma => 3.0,
            };
            cbd.fx0 = [e.gamma, km, e.similarity, e.smoothness];
            cbd.fx1 = [e.spill, e.key_opacity, e.sharpness, 1.0];
            cbd.keyc = e.key_color;
            cbd.misc[0] = e.opaque as i32 as f32;
            cbd.luma = e.luma;
            let off = |speed: f32| (speed as f64 * it.time).rem_euclid(1.0) as f32;
            cbd.scroll = [off(e.scroll[0]), off(e.scroll[1]), 1.0 / tw, 1.0 / th];
        }
        let luma_srv = match it.luma {
            Some((lt, time, soft, inv)) => {
                cbd.lumap = [1.0, time, soft, inv as i32 as f32];
                Some(self.srv_for(lt)?)
            }
            None => None,
        };
        let mask_srv = match it.mask {
            Some((mt, kind, col)) => {
                cbd.maskp[0] = 1.0;
                cbd.maskp[1] = kind as f32;
                cbd.maskc = col;
                Some(self.srv_for(mt)?)
            }
            None => None,
        };
        let clut_srv = match it.clut {
            Some((ct, amount)) => {
                cbd.maskp[2] = 1.0;
                cbd.maskp[3] = amount;
                Some(self.srv_for(ct)?)
            }
            None => None,
        };
        let blend = match blend_override {
            Some(b) => b,
            None => self.blend_state(it.blend)?,
        };
        let samp = if it.filter == ScaleFilter::Point {
            &self.point
        } else {
            &self.linear
        };
        unsafe {
            ctx.UpdateSubresource(&self.cb, 0, None, &cbd as *const _ as _, 0, 0);
            ctx.PSSetShaderResources(0, Some(&[srv, luma_srv, mask_srv, clut_srv]));
            ctx.PSSetSamplers(0, Some(&[Some(samp.clone())]));
            ctx.OMSetBlendState(&blend, None, 0xffff_ffff);
            ctx.Draw(4, 0);
        }
        Ok(())
    }

    fn full_pass(
        &self,
        ps: &ID3D11PixelShader,
        src: &ID3D11ShaderResourceView,
        rtv: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
    ) {
        let ctx = &self.dev.context;
        self.set_target(rtv, w, h);
        unsafe {
            ctx.VSSetShader(&self.vs_full, None);
            ctx.PSSetShader(ps, None);
            ctx.PSSetShaderResources(0, Some(&[Some(src.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.linear.clone())]));
            ctx.OMSetBlendState(&self.no_blend, None, 0xffff_ffff);
            ctx.Draw(4, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
        }
    }

    /// render_convert_texture: scale canvas to output size and convert to NV12 planes.
    pub fn convert_output(&mut self) {
        let src = self.canvas_rt.srv.clone();
        let (y, uv) = (self.out_y.rtv.clone(), self.out_uv.rtv.clone());
        self.full_pass(&self.ps_y.clone(), &src, &y, self.out_y.w, self.out_y.h);
        self.full_pass(&self.ps_uv.clone(), &src, &uv, self.out_uv.w, self.out_uv.h);
    }

    /// NV12 planes as GPU textures (for future texture-based encoders).
    pub fn output_textures(&self) -> (&ID3D11Texture2D, &ID3D11Texture2D) {
        (&self.out_y.tex, &self.out_uv.tex)
    }

    /// stage_output_texture + download_frame: copy this frame to a staging
    /// surface and read back the *previous* one (avoids a GPU stall).
    /// `write` receives (Y plane, UV plane) tightly packed.
    pub fn download(&mut self, active: bool, write: impl FnOnce(&[u8], &[u8])) -> Result<()> {
        if !active {
            self.readback = None; // MEMORY: free staging surfaces when unused
            return Ok(());
        }
        if self.readback.is_none() {
            let (w, h) = self.output;
            let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
            self.readback = Some(Readback {
                y: [
                    self.dev.staging(w, h, DXGI_FORMAT_R8_UNORM)?,
                    self.dev.staging(w, h, DXGI_FORMAT_R8_UNORM)?,
                ],
                uv: [
                    self.dev.staging(cw, ch, DXGI_FORMAT_R8G8_UNORM)?,
                    self.dev.staging(cw, ch, DXGI_FORMAT_R8G8_UNORM)?,
                ],
                cur: 0,
                primed: false,
            });
        }
        let ctx = self.dev.context.clone();
        let (w, h) = self.output;
        let rb = self.readback.as_mut().unwrap();
        let cur = rb.cur;
        unsafe {
            ctx.CopyResource(&rb.y[cur], &self.out_y.tex);
            ctx.CopyResource(&rb.uv[cur], &self.out_uv.tex);
        }
        let prev = 1 - cur;
        rb.cur = prev;
        if !rb.primed {
            rb.primed = true;
            return Ok(());
        }
        let y = map_plane(&ctx, &rb.y[prev], w as usize, h as usize)?;
        let uv = map_plane(
            &ctx,
            &rb.uv[prev],
            (w.div_ceil(2) * 2) as usize,
            h.div_ceil(2) as usize,
        )?;
        write(&y, &uv);
        Ok(())
    }

    /// Downscaled RGBA preview of the canvas, `max_w` wide.
    /// Small read-back of the canvas for multiview.
    pub fn thumbnail(&mut self, max_w: u32) -> Result<(u32, u32, Vec<u8>)> {
        std::mem::swap(&mut self.preview_rt, &mut self.thumb_rt);
        std::mem::swap(&mut self.preview_stage, &mut self.thumb_stage);
        let r = self.preview(max_w);
        std::mem::swap(&mut self.preview_rt, &mut self.thumb_rt);
        std::mem::swap(&mut self.preview_stage, &mut self.thumb_stage);
        r
    }

    pub fn preview(&mut self, max_w: u32) -> Result<(u32, u32, Vec<u8>)> {
        let pw = max_w.min(self.canvas.0).max(16);
        let ph = ((pw as u64 * self.canvas.1 as u64) / self.canvas.0 as u64).max(9) as u32;
        if self.preview_rt.as_ref().map(|t| (t.w, t.h)) != Some((pw, ph)) {
            self.preview_rt = Some(Target::new(&self.dev, pw, ph, DXGI_FORMAT_R8G8B8A8_UNORM)?);
            self.preview_stage = Some(self.dev.staging(pw, ph, DXGI_FORMAT_R8G8B8A8_UNORM)?);
        }
        let rt = self.preview_rt.as_ref().unwrap();
        let (rtv, tex) = (rt.rtv.clone(), rt.tex.clone());
        let src = self.canvas_rt.srv.clone();
        self.full_pass(&self.ps_copy.clone(), &src, &rtv, pw, ph);
        let stage = self.preview_stage.clone().unwrap();
        unsafe { self.dev.context.CopyResource(&stage, &tex) };
        let data = map_plane(&self.dev.context, &stage, (pw * 4) as usize, ph as usize)?;
        Ok((pw, ph, data))
    }
}

fn map_plane(
    ctx: &ID3D11DeviceContext,
    t: &ID3D11Texture2D,
    row_bytes: usize,
    rows: usize,
) -> Result<Vec<u8>> {
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { ctx.Map(t, 0, D3D11_MAP_READ, 0, Some(&mut m))? };
    let mut out = vec![0u8; row_bytes * rows];
    unsafe {
        for r in 0..rows {
            let src = (m.pData as *const u8).add(r * m.RowPitch as usize);
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr().add(r * row_bytes), row_bytes);
        }
        ctx.Unmap(t, 0);
    }
    Ok(out)
}

/// Blend modes as in libobs obs_sceneitem_blend (straight alpha).
fn make_blend(d: &ID3D11Device, b: Option<BlendType>) -> Result<ID3D11BlendState> {
    let mut rt = D3D11_RENDER_TARGET_BLEND_DESC {
        BlendEnable: b.is_some().into(),
        SrcBlend: D3D11_BLEND_SRC_ALPHA,
        DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
        BlendOp: D3D11_BLEND_OP_ADD,
        SrcBlendAlpha: D3D11_BLEND_ONE,
        DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
        BlendOpAlpha: D3D11_BLEND_OP_ADD,
        RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
    };
    match b {
        Some(BlendType::Additive) => {
            rt.DestBlend = D3D11_BLEND_ONE;
        }
        Some(BlendType::Subtract) => {
            rt.DestBlend = D3D11_BLEND_ONE;
            rt.BlendOp = D3D11_BLEND_OP_REV_SUBTRACT;
        }
        Some(BlendType::Screen) => {
            rt.SrcBlend = D3D11_BLEND_ONE;
            rt.DestBlend = D3D11_BLEND_INV_SRC_COLOR;
        }
        Some(BlendType::Multiply) => {
            rt.SrcBlend = D3D11_BLEND_DEST_COLOR;
            rt.DestBlend = D3D11_BLEND_INV_SRC_ALPHA;
        }
        Some(BlendType::Lighten) => {
            rt.SrcBlend = D3D11_BLEND_ONE;
            rt.DestBlend = D3D11_BLEND_ONE;
            rt.BlendOp = D3D11_BLEND_OP_MAX;
        }
        Some(BlendType::Darken) => {
            rt.SrcBlend = D3D11_BLEND_ONE;
            rt.DestBlend = D3D11_BLEND_ONE;
            rt.BlendOp = D3D11_BLEND_OP_MIN;
        }
        _ => {}
    }
    let desc = D3D11_BLEND_DESC {
        AlphaToCoverageEnable: false.into(),
        IndependentBlendEnable: false.into(),
        RenderTarget: [rt; 8],
    };
    let mut s = None;
    unsafe { d.CreateBlendState(&desc, Some(&mut s))? };
    Ok(s.unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GPU smoke test: compile shaders, draw a red item over half the canvas,
    /// convert to NV12 and read it back. Skipped when no D3D11 device exists.
    #[test]
    fn renders_and_converts() {
        let dev = match Device::new() {
            Ok(d) => d,
            Err(e) if std::env::var_os("OBSR_REQUIRE_D3D").is_none() => {
                eprintln!("no D3D11 device ({e}), skipping");
                return;
            }
            Err(e) => panic!("D3D11 device required: {e}"),
        };
        let mut comp = Compositor::new(&dev, (64, 32), (64, 32)).expect("shaders compile");
        let item = DrawItem {
            source: DrawSource::Color {
                rgba: [1.0, 0.0, 0.0, 1.0],
                width: 32,
                height: 32,
            },
            deinterlace: None,
            passes: Vec::new(),
            key: "t",
            transform: Affine2::IDENTITY,
            crop: Crop::default(),
            filter: ScaleFilter::Disable,
            blend: BlendType::Normal,
            opacity: 1.0,
            effect: None,
            time: 0.0,
            luma: None,
            mask: None,
            clut: None,
        };
        let mut got = None;
        for _ in 0..2 {
            comp.render_scene(std::slice::from_ref(&item)).unwrap();
            comp.convert_output();
            comp.download(true, |y, uv| got = Some((y.to_vec(), uv.to_vec())))
                .unwrap();
        }
        let (y, uv) = got.expect("frame downloaded");
        assert_eq!(y.len(), 64 * 32);
        assert_eq!(uv.len(), 64 * 16);
        // left half red: Y = 16 + 219*0.2126 = 62.6, right half black: Y = 16
        assert!(
            (y[5 * 64 + 4] as i32 - 63).abs() <= 2,
            "red Y {}",
            y[5 * 64 + 4]
        );
        assert!(
            (y[5 * 64 + 60] as i32 - 16).abs() <= 2,
            "black Y {}",
            y[5 * 64 + 60]
        );
        // Cb = 128 - 224*0.1146 = 102.3, Cr = 128 + 112 = 240
        let (u, v) = (uv[2 * 64 + 4] as i32, uv[2 * 64 + 5] as i32);
        assert!((u - 102).abs() <= 3 && (v - 240).abs() <= 3, "uv {u} {v}");
        let (pw, ph, rgba) = comp.preview(32).unwrap();
        assert_eq!((pw, ph), (32, 16));
        assert!(
            rgba[0] > 240 && rgba[1] < 15 && rgba[2] < 15,
            "preview {:?}",
            &rgba[..4]
        );
    }

    /// Two key-opacity passes chain (0.5 * 0.5) like separate OBS filters.
    #[test]
    fn filter_passes_chain() {
        let Ok(dev) = Device::new() else {
            assert!(std::env::var_os("OBSR_REQUIRE_D3D").is_none());
            return;
        };
        let mut comp = Compositor::new(&dev, (16, 16), (16, 16)).unwrap();
        let px: Vec<u8> = std::iter::repeat([255u8, 255, 255, 255])
            .take(16 * 16)
            .flatten()
            .collect();
        let tex = crate::text::upload(&dev, 16, 16, &px).unwrap();
        let mut e = obsr_core::video_filters::VideoEffect::default();
        e.matrix[3] = [0.0, 0.0, 0.0, 0.5];
        let item = DrawItem {
            source: DrawSource::Texture {
                texture: &tex,
                width: 16,
                height: 16,
            },
            deinterlace: None,
            passes: vec![
                Pass {
                    effect: &e,
                    mask: None,
                    clut: None,
                },
                Pass {
                    effect: &e,
                    mask: None,
                    clut: None,
                },
            ],
            key: "white",
            transform: Affine2::IDENTITY,
            crop: Crop::default(),
            filter: ScaleFilter::Disable,
            blend: BlendType::Normal,
            opacity: 1.0,
            effect: None,
            time: 0.0,
            luma: None,
            mask: None,
            clut: None,
        };
        comp.render_scene(std::slice::from_ref(&item)).unwrap();
        let (_, _, rgba) = comp.preview(16).unwrap();
        // white at 25% alpha over black
        assert!((rgba[0] as i32 - 64).abs() <= 4, "got {:?}", &rgba[..4]);
    }
}
