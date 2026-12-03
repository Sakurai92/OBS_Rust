//! Scene compositor, video filters, transitions and output conversion on D3D11.
//! Port (by behaviour) of libobs/obs-video.c (render_main_texture,
//! render_convert_texture, stage_output_texture), scene item drawing from
//! obs-scene.c, filter rendering from plugins/obs-filters/data/*.effect and
//! transitions from plugins/obs-transitions/data/*.effect.
//!
//! MEMORY: everything that is not always needed is created on demand and
//! dropped when unused: readback surfaces (only while recording/streaming),
//! the studio-mode canvas, the two transition canvases (only during a
//! transition), and per-source filter targets (only while filters exist).

use crate::d3d::{compile, texture_size, Device};
use obsr_core::math::Affine2;
use obsr_core::scene::{BlendType, Crop, ScaleFilter};
use obsr_core::video_filters::{MaskKind, VideoFilter};
use std::collections::HashMap;
use windows::core::{Interface, Result};
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const SHADERS: &str = r#"
cbuffer ItemParams : register(b0) {
    float4 xform0;   // a, b, c, d
    float4 xform1;   // tx, ty, quad_w, quad_h
    float4 uvrect;   // u0, v0, u1, v1
    float4 canvas;   // canvas_w, canvas_h, mode, opacity
    float4 color;    // solid color (mode 1)
    float4 hdr;      // canvas is linear HDR, source is scRGB, SDR->HDR mult, scRGB->SDR mult
    float4 misc;     // x: draw into an sRGB view (blend in linear light)
};
cbuffer PassParams : register(b1) {
    float4 fp0; float4 fp1; float4 fp2; float4 fp3;
    float4 uvx;      // uv mul.xy, uv add.zw
    row_major float4x4 fm;
};
Texture2D tex : register(t0);
Texture2D tex2 : register(t1);
Texture2D lumatex : register(t2);
SamplerState samp : register(s0);
SamplerState sampwrap : register(s1);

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

float3 srgb_to_linear(float3 c) {
    return c <= 0.04045 ? c / 12.92 : pow(max((c + 0.055) / 1.055, 0.0), 2.4);
}
float3 linear_to_srgb(float3 c) {
    c = max(c, 0.0);
    return c <= 0.0031308 ? c * 12.92 : 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}
// highlights above 0.8 roll off smoothly towards 1.0 (on max(r, g, b))
float3 tonemap_sdr(float3 c) {
    float m = max(max(c.r, c.g), c.b);
    if (m <= 0.8) return max(c, 0.0);
    float t = 0.8 + 0.2 * (1.0 - exp(-(m - 0.8) / 0.2));
    return max(c, 0.0) * (t / m);
}
// scRGB (linear, 1.0 = 80 nits) -> SDR sRGB, white at the display's SDR level
float3 scrgb_to_sdr(float3 c, float mult) { return linear_to_srgb(tonemap_sdr(c * mult)); }

float4 ps_item(VOut i) : SV_Target {
    float4 c = (canvas.z > 0.5 && canvas.z < 1.5) ? color : tex.Sample(samp, i.uv);
    if (canvas.z > 1.5) c.a = 1.0; // opaque source
    bool canvas_hdr = hdr.x > 0.5;
    bool src_scrgb = hdr.y > 0.5;
    bool lin_out = misc.x > 0.5;
    if (src_scrgb && !canvas_hdr) {
        c.rgb = lin_out ? tonemap_sdr(c.rgb * hdr.w) : scrgb_to_sdr(c.rgb, hdr.w);
    } else if (!src_scrgb && canvas_hdr) {
        c.rgb = srgb_to_linear(c.rgb) * hdr.z;
    } else if (lin_out) {
        // the sRGB view encodes again on write; premultiplied colour is
        // linearised per channel like OBS' sRGB-aware sources
        c.rgb = c.a > 0.0 ? srgb_to_linear(c.rgb / c.a) * c.a : c.rgb;
    }
    c.a *= canvas.w;
    return c;
}

// HDR canvas -> SDR preview / readback
float4 ps_hdr_preview(VOut i) : SV_Target {
    float4 c = tex.Sample(samp, i.uv);
    return float4(scrgb_to_sdr(c.rgb, fp0.x), 1.0);
}
// HDR preview swap chain (scRGB): canvas as-is when HDR, SDR canvas mapped
// to the display's SDR white (fp0.x = white / 80, fp0.y = canvas is HDR)
float4 ps_preview_scrgb(VOut i) : SV_Target {
    float4 c = tex.Sample(samp, i.uv);
    if (fp0.y > 0.5) return float4(c.rgb, 1.0);
    return float4(srgb_to_linear(c.rgb) * fp0.x, 1.0);
}
float4 ps_solid(VOut i) : SV_Target { return fp0; }

// scRGB source -> SDR before (8-bit) filters
float4 ps_scrgb_sdr(VOut i) : SV_Target {
    float4 c = tex.Sample(samp, i.uv);
    return float4(scrgb_to_sdr(c.rgb, fp0.x), c.a);
}

// HDR output: scRGB (709 primaries) -> Rec. 2020 PQ / HLG, 10-bit limited
// range YCbCr written as P010 (16-bit, value << 6). fp3 = (1 PQ / 2 HLG, peak nits)
float3 hdr_encode(float3 c) {
    float3 l = max(c, 0.0);
    float3 r = float3(dot(l, float3(0.6274, 0.3293, 0.0433)),
                      dot(l, float3(0.0691, 0.9195, 0.0114)),
                      dot(l, float3(0.0164, 0.0880, 0.8956)));
    float3 nits = r * 80.0;
    if (fp3.x < 1.5) {
        float3 y = pow(saturate(nits / 10000.0), 0.1593017578125);
        return pow((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y), 78.84375);
    }
    float3 e = saturate(nits / fp3.y);
    return e <= 1.0 / 12.0 ? sqrt(3.0 * e)
                           : 0.17883277 * log(max(12.0 * e - 0.28466892, 1e-6)) + 0.55991073;
}
float ps_y_hdr(VOut i) : SV_Target {
    float3 e = hdr_encode(tex.Sample(samp, i.uv).rgb);
    float y = dot(e, float3(0.2627, 0.6780, 0.0593));
    return (64.0 + 876.0 * y) * 64.0 / 65535.0;
}
float2 ps_uv_hdr(VOut i) : SV_Target {
    float3 e = hdr_encode(tex.Sample(samp, i.uv).rgb);
    float y = dot(e, float3(0.2627, 0.6780, 0.0593));
    float cb = (e.b - y) / 1.8814;
    float cr = (e.r - y) / 1.4746;
    return (512.0 + 896.0 * float2(cb, cr)) * 64.0 / 65535.0;
}

VOut vs_full(uint id : SV_VertexID) {
    float2 c = float2(id & 1, id >> 1);
    VOut o;
    o.pos = float4(c.x * 2.0 - 1.0, 1.0 - c.y * 2.0, 0.0, 1.0);
    o.uv = c;
    return o;
}

VOut vs_pass(uint id : SV_VertexID) {
    VOut o = vs_full(id);
    o.uv = o.uv * uvx.xy + uvx.zw;
    return o;
}

float4 ps_copy(VOut i) : SV_Target { return float4(tex.Sample(samp, i.uv).rgb, 1.0); }
float4 ps_copy_a(VOut i) : SV_Target { return tex.Sample(samp, i.uv); }
float4 ps_copy_wrap(VOut i) : SV_Target { return tex.Sample(sampwrap, i.uv); }

// Output downscale (OBS "縮小フィルタ"): fp0 = (src w, src h, mode, 0)
// mode 1 bicubic (16 taps), 2 lanczos (36 taps), 3 area; fp1 = (dst w, dst h)
float cubic_w(float x) {
    x = abs(x);
    // Catmull-Rom style (a = -0.5), like OBS' bicubic_scale.effect
    if (x < 1.0) return (1.5 * x - 2.5) * x * x + 1.0;
    if (x < 2.0) return ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0;
    return 0.0;
}
float lanczos_w(float x) {
    x = abs(x);
    if (x < 1e-5) return 1.0;
    if (x >= 3.0) return 0.0;
    float px = 3.14159265 * x;
    return 3.0 * sin(px) * sin(px / 3.0) / (px * px);
}
float4 ps_resample(VOut i) : SV_Target {
    float2 src = fp0.xy;
    float2 texel = 1.0 / src;
    float2 pos = i.uv * src - 0.5;
    float2 base = floor(pos);
    float2 f = pos - base;
    float4 acc = 0;
    float wsum = 0;
    if (fp0.z > 2.5) {
        // area: average of the source texels the output pixel covers
        float2 ratio = max(src / fp1.xy, 1.0);
        float2 start = i.uv * src - ratio * 0.5;
        for (int y = 0; y < 4; y++) for (int x = 0; x < 4; x++) {
            float2 p = start + (float2(x, y) + 0.5) * ratio / 4.0;
            acc += tex.SampleLevel(samp, p * texel, 0);
        }
        return acc / 16.0;
    }
    int r = fp0.z > 1.5 ? 3 : 2;
    for (int y = -r + 1; y <= r; y++) {
        for (int x = -r + 1; x <= r; x++) {
            float wx = r == 3 ? lanczos_w(x - f.x) : cubic_w(x - f.x);
            float wy = r == 3 ? lanczos_w(y - f.y) : cubic_w(y - f.y);
            float w = wx * wy;
            acc += tex.SampleLevel(samp, (base + float2(x, y) + 0.5) * texel, 0) * w;
            wsum += w;
        }
    }
    return saturate(acc / max(wsum, 1e-5));
}

// RGB → YUV (OBS' color space / range): fp0 = Y coeffs + y scale,
// fp1 = U coeffs + uv scale, fp2 = V coeffs + y offset
float ps_y(VOut i) : SV_Target {
    float3 rgb = tex.Sample(samp, i.uv).rgb;
    return dot(rgb, fp0.xyz) * fp0.w + fp2.w;
}
float2 ps_uv(VOut i) : SV_Target {
    float3 rgb = tex.Sample(samp, i.uv).rgb;
    float u = dot(rgb, fp1.xyz);
    float v = dot(rgb, fp2.xyz);
    return float2(u, v) * fp1.w + (128.0 / 255.0);
}

// ---- filters (obs-filters/data/*.effect), straight alpha
float4 calc_color(float4 c, float contrast, float brightness, float gamma) {
    return float4(pow(max(c.rgb, 0.0), gamma) * contrast + brightness, c.a);
}

float4 ps_color_matrix(VOut i) : SV_Target {
    float4 c = tex.Sample(samp, i.uv);
    c.rgb = pow(max(c.rgb, 0.0), fp0.x);
    return saturate(mul(c, fm));
}

float chroma_dist(float3 rgb) {
    float cb = dot(rgb, float3(-0.100644, -0.338572, 0.439216)) + 0.501961;
    float cr = dot(rgb, float3(0.439216, -0.398942, -0.040274)) + 0.501961;
    return distance(fp0.xy, float2(cb, cr));
}
float4 ps_chroma(VOut i) : SV_Target {
    float4 c = tex.Sample(samp, i.uv);
    float2 px = fp2.yz;
    float2 h = px / 2.0;
    float2 p0 = float2(px.x, h.y);
    float2 p1 = float2(h.x, -px.y);
    float d = chroma_dist(tex.Sample(samp, i.uv - p0).rgb);
    d += chroma_dist(tex.Sample(samp, i.uv + p0).rgb);
    d += chroma_dist(tex.Sample(samp, i.uv - p1).rgb);
    d += chroma_dist(tex.Sample(samp, i.uv + p1).rgb);
    d *= 2.0;
    d += chroma_dist(c.rgb);
    d /= 9.0;
    float base = d - fp0.z;
    float full = pow(saturate(base / fp0.w), 1.5);
    float spill = pow(saturate(base / fp1.x), 1.5);
    c.a *= fp1.y * full;
    float desat = dot(c.rgb, float3(0.2126, 0.7152, 0.0722));
    c.rgb = lerp(float3(desat, desat, desat), c.rgb, spill);
    return calc_color(c, fp1.z, fp1.w, fp2.x);
}

float4 ps_color_key(VOut i) : SV_Target {
    float4 c = tex.Sample(samp, i.uv);
    float d = distance(fp0.rgb, c.rgb);
    c.a *= fp1.y * saturate(max(d - fp0.w, 0.0) / fp1.x);
    return calc_color(c, fp1.z, fp1.w, fp2.x);
}

float4 ps_luma_key(VOut i) : SV_Target {
    float4 c = tex.Sample(samp, i.uv);
    float l = dot(c.rgb, float3(0.2126, 0.7152, 0.0722));
    float lo = smoothstep(fp0.y, fp0.y + fp0.w, l);
    float hi = 1.0 - smoothstep(fp0.x - fp0.z, fp0.x, l);
    c.a *= lo * hi;
    return c;
}

// color-grade-filter: 512x512 LUT image, 8x8 tiles of 64x64 (x = red,
// y = green, tile = blue), blended with the original by fp0.x
float4 ps_lut(VOut i) : SV_Target {
    float4 c = tex.Sample(samp, i.uv);
    float3 v = saturate(c.rgb) * 63.0;
    float b0 = floor(v.b);
    float b1 = min(b0 + 1.0, 63.0);
    float f = v.b - b0;
    float2 rg = v.rg + 0.5;
    float2 t0 = float2(fmod(b0, 8.0), floor(b0 / 8.0));
    float2 t1 = float2(fmod(b1, 8.0), floor(b1 / 8.0));
    float3 l0 = tex2.Sample(samp, (t0 * 64.0 + rg) / 512.0).rgb;
    float3 l1 = tex2.Sample(samp, (t1 * 64.0 + rg) / 512.0).rgb;
    c.rgb = lerp(c.rgb, lerp(l0, l1, f), fp0.x);
    return c;
}

// deinterlace: fp0 = (mode, field (0 top / 1 bottom), 1/h, h)
// deinterlace_base.effect (libobs): tex = current frame, tex2 = previous
// frame; fp0 = (mode, field order, frame2, 0), fp1.xy = size in pixels.
// mode = obs_deinterlace_mode: 1 discard, 2 retro, 3 blend, 4 blend 2x,
// 5 linear, 6 linear 2x, 7 yadif, 8 yadif 2x.
float4 di_img(int2 t, int x, int y) { return tex.Load(int3(t + int2(x, y), 0)); }
float4 di_prev(int2 t, int x, int y) { return tex2.Load(int3(t + int2(x, y), 0)); }
float4 di_at(int2 t, int x, int y, int field) {
    return field == 0 ? di_img(t, x, y) : di_prev(t, x, y);
}
float4 yadif(int2 t, int field, bool mode0) {
    if ((t.y % 2) == field)
        return di_at(t, 0, 0, field);
    float4 c = di_at(t, 0, 1, field);
    float4 d = (di_prev(t, 0, 0) + di_img(t, 0, 0)) / 2;
    float4 e = di_at(t, 0, -1, field);
    float4 td0 = abs(di_prev(t, 0, 0) - di_img(t, 0, 0)) / 2;
    float4 td1 = (abs(di_prev(t, 0, 1) - c) + abs(di_prev(t, 0, -1) - e)) / 2;
    float4 td2 = (abs(di_img(t, 0, 1) - c) + abs(di_img(t, 0, -1) - e)) / 2;
    float4 diff = max(td0, max(td1, td2));
    float4 sp = (c + e) / 2;
    float4 ss = abs(di_at(t, -1, 1, field) - di_at(t, -1, -1, field)) + abs(c - e) +
                abs(di_at(t, 1, 1, field) - di_at(t, 1, -1, field)) - 1;
    [unroll] for (int k = 0; k < 2; k++) {
        int lv = k == 0 ? -1 : 1;
        float4 score = abs(di_at(t, -1 + lv, 1, field) - di_at(t, -1 - lv, -1, field)) +
                       abs(di_at(t, lv, 1, field) - di_at(t, -lv, -1, field)) +
                       abs(di_at(t, 1 + lv, 1, field) - di_at(t, 1 - lv, -1, field));
        float4 m1 = score < ss ? 1.0 : 0.0;
        ss = lerp(ss, score, m1);
        sp = lerp(sp, (di_at(t, lv, -1, field) + di_at(t, -lv, 1, field)) / 2, m1);
        int l2 = lv * 2;
        float4 score2 = abs(di_at(t, -1 + l2, 1, field) - di_at(t, -1 - l2, -1, field)) +
                        abs(di_at(t, l2, 1, field) - di_at(t, -l2, -1, field)) +
                        abs(di_at(t, 1 + l2, 1, field) - di_at(t, 1 - l2, -1, field));
        float4 m2 = m1 * (score2 < ss ? 1.0 : 0.0);
        ss = lerp(ss, score2, m2);
        sp = lerp(sp, (di_at(t, l2, -1, field) + di_at(t, -l2, 1, field)) / 2, m2);
    }
    if (mode0) {
        float4 b = (di_prev(t, 0, 2) + di_img(t, 0, 2)) / 2;
        float4 f = (di_prev(t, 0, -2) + di_img(t, 0, -2)) / 2;
        float4 mx = max(d - e, max(d - c, min(b - c, f - e)));
        float4 mn = min(d - e, min(d - c, max(b - c, f - e)));
        diff = max(diff, max(mn, -mx));
    } else {
        diff = max(diff, max(min(d - e, d - c), -max(d - e, d - c)));
    }
    return clamp(sp, d - diff, d + diff);
}
float4 di_discard(int2 t, int field) {
    t.y = t.y / 2 * 2;
    return di_img(t, 0, field);
}
float4 di_linear(int2 t, int field) {
    if ((t.y % 2) == field) return di_img(t, 0, 0);
    return (di_img(t, 0, -1) + di_img(t, 0, 1)) / 2;
}
float4 ps_deinterlace(VOut i) : SV_Target {
    int2 t = int2(i.uv * fp1.xy);
    int mode = int(fp0.x + 0.5);
    int field = int(fp0.y + 0.5);
    bool frame2 = fp0.z > 0.5;
    if (mode == 1) return di_discard(t, field);
    if (mode == 2) return di_discard(t, frame2 ? field : 1 - field);
    if (mode == 3) return (di_img(t, 0, 0) + di_img(t, 0, 1)) / 2;
    if (mode == 4) return frame2 ? (di_img(t, 0, 0) + di_img(t, 0, 1)) / 2
                                 : (di_img(t, 0, 0) + di_prev(t, 0, 1)) / 2;
    if (mode == 5) return di_linear(t, field);
    if (mode == 6) return di_linear(t, frame2 ? field : 1 - field);
    if (mode == 8) return yadif(t, frame2 ? 1 - field : field, true);
    return yadif(t, field, true);
}

// rtx_greenscreen.effect: rgba *= smoothstep(threshold - 0.1, threshold, mask.a)
float4 ps_nvmask(VOut i) : SV_Target {
    float4 c = tex.Sample(samp, i.uv);
    return c * smoothstep(fp0.x - 0.1, fp0.x, tex2.Sample(samp, i.uv).a);
}

// rtx_blur.effect: lerp(blurred, image, smoothstep(0.85, 0.95, mask.a));
// fp0.y = 1 for background blur (else the whole image is blurred)
float4 ps_nvblur(VOut i) : SV_Target {
    float4 c = tex.Sample(samp, i.uv);
    float3 b = tex2.Sample(samp, i.uv).rgb;
    float m = fp0.y > 0.5 ? smoothstep(0.85, 0.95, lumatex.Sample(samp, i.uv).a) : 0.0;
    return float4(lerp(b, c.rgb, m), c.a);
}

// stinger_matte_transition.effect: lerp(A, B, luma(matte)); fp0 = matte uv
// offset/scale, fp1.x = invert
float4 ps_matte(VOut i) : SV_Target {
    float4 a = tex.Sample(samp, i.uv);
    float4 b = tex2.Sample(samp, i.uv);
    float3 m = lumatex.Sample(samp, fp0.xy + i.uv * fp0.zw).rgb;
    float l = dot(m, float3(0.2126, 0.7152, 0.0722));
    l = fp1.x > 0.5 ? 1.0 - l : l;
    return lerp(a, b, l);
}

float4 ps_sharp(VOut i) : SV_Target {
    float2 px = fp0.yz;
    float4 E = tex.Sample(samp, i.uv);
    float4 B = tex.Sample(samp, i.uv + float2(0, -px.y));
    float4 D = tex.Sample(samp, i.uv + float2(-px.x, 0));
    float4 F = tex.Sample(samp, i.uv + float2(px.x, 0));
    float4 H = tex.Sample(samp, i.uv + float2(0, px.y));
    float4 c = 8 * E - B - D - F - H;
    c -= tex.Sample(samp, i.uv + float2(-px.x, -px.y));
    c -= tex.Sample(samp, i.uv + float2(px.x, -px.y));
    c -= tex.Sample(samp, i.uv + float2(-px.x, px.y));
    c -= tex.Sample(samp, i.uv + float2(px.x, px.y));
    bool edge = (distance(E, F) != 0.0 && distance(E, D) != 0.0) || (distance(E, B) != 0.0 && distance(E, H) != 0.0);
    return edge ? saturate(E + c * fp0.x) : E;
}

float4 ps_mask(VOut i) : SV_Target {
    float4 c = tex.Sample(samp, i.uv) * fp0;
    float4 m = tex2.Sample(samp, i.uv);
    int kind = (int)fp1.x;
    if (kind == 0) c.a *= m.a;
    else if (kind == 1) c.a *= (m.r + m.g + m.b) / 3.0;
    else if (kind == 2) c.rgb = saturate(c.rgb * m.rgb);
    else if (kind == 3) c.rgb = saturate(c.rgb + m.rgb);
    else c.rgb = saturate(c.rgb - m.rgb);
    return c;
}

// ---- transitions (obs-transitions/data/*.effect); t0 = A (from), t1 = B (to)
float4 ps_transition(VOut i) : SV_Target {
    float t = fp0.x;
    int kind = (int)fp0.y;
    float2 dir = fp0.zw;
    float2 uv = i.uv;
    if (kind == 1) { // slide
        float2 a = uv + dir * t;
        float2 b = uv - dir * (1.0 - t);
        bool out_a = any(a != saturate(a));
        return out_a ? tex2.Sample(samp, b) : tex.Sample(samp, a);
    }
    if (kind == 2) { // swipe; fp2.w = swipe_in
        bool swipe_in = fp2.w > 0.5;
        float2 s = swipe_in ? -dir * (1.0 - t) : dir * t;
        float2 su = uv + s;
        bool outside = any(su != saturate(su));
        if (swipe_in) return outside ? tex.Sample(samp, uv) : tex2.Sample(samp, su);
        return outside ? tex2.Sample(samp, uv) : tex.Sample(samp, su);
    }
    if (kind == 3) { // fade to color; fp2.x = switch point
        float sp = fp2.x;
        if (t < sp) return lerp(tex.Sample(samp, uv), fp1, t / sp);
        return lerp(fp1, tex2.Sample(samp, uv), (t - sp) / (1.0 - sp));
    }
    return lerp(tex.Sample(samp, uv), tex2.Sample(samp, uv), t);
}

float4 ps_luma_wipe(VOut i) : SV_Target {
    float progress = fp0.x;
    float softness = fp2.y;
    float l = lumatex.Sample(samp, i.uv).x;
    if (fp2.z > 0.5) l = 1.0 - l;
    float time = lerp(0.0, 1.0 + softness, progress);
    float4 a = tex.Sample(samp, i.uv);
    float4 b = tex2.Sample(samp, i.uv);
    if (l <= time - softness) return b;
    if (l >= time) return a;
    return lerp(a, b, (time - l) / max(softness, 1e-5));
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
    hdr: [f32; 4],
    misc: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PassCb {
    fp: [[f32; 4]; 4],
    uvx: [f32; 4],
    fm: [[f32; 4]; 4],
}
impl Default for PassCb {
    fn default() -> Self {
        Self {
            fp: [[0.0; 4]; 4],
            uvx: [1.0, 1.0, 0.0, 0.0],
            fm: [[0.0; 4]; 4],
        }
    }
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
    /// blend in linear light (OBS blend_method "default"); false = "srgb_off"
    pub srgb: bool,
    pub opacity: f32,
    pub alpha: AlphaMode,
}

/// How a source texture's alpha channel is interpreted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlphaMode {
    Straight,
    /// Direct2D output (text)
    Premultiplied,
    /// Captures: alpha is ignored (WGC can return alpha 0 for desktop pixels)
    Opaque,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Canvas {
    Program,
    Studio,
    TransA,
    TransB,
    /// Scene thumbnails for the multiview (one scene per frame).
    Multiview,
    /// Scene / source projectors and screenshots (one view at a time).
    View,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TransitionKind {
    Fade,
    Slide {
        dir: [f32; 2],
    },
    Swipe {
        dir: [f32; 2],
        swipe_in: bool,
    },
    FadeToColor {
        color: [f32; 4],
        switch_point: f32,
    },
    LumaWipe {
        image: String,
        softness: f32,
        invert: bool,
    },
    /// Stinger (obs-transitions/transition-stinger.c): a video played over
    /// the switch; scenes cut at `point` (0..1 of the video).
    Stinger {
        path: String,
        point: f32,
        /// track matte: (layout 0 side-by-side / 1 stacked / 2 separate file /
        /// 3 mask only, separate matte file, invert)
        matte: Option<(u8, String, bool)>,
    },
}

impl TransitionKind {
    /// From an OBS transition id + settings (transition-*.c update functions).
    pub fn from_obs(id: &str, s: &serde_json::Map<String, serde_json::Value>) -> Option<Self> {
        let dir = || match s
            .get("direction")
            .and_then(|v| v.as_str())
            .unwrap_or("left")
        {
            "right" => [-1.0, 0.0],
            "up" => [0.0, 1.0],
            "down" => [0.0, -1.0],
            _ => [1.0, 0.0],
        };
        Some(match id {
            "fade_transition" => Self::Fade,
            "slide_transition" => Self::Slide { dir: dir() },
            "swipe_transition" => Self::Swipe {
                dir: dir(),
                swipe_in: s.get("swipe_in").and_then(|v| v.as_bool()).unwrap_or(false),
            },
            "fade_to_color_transition" => {
                let c = s
                    .get("color")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0xFF00_0000) as u32;
                let sp =
                    s.get("switch_point").and_then(|v| v.as_i64()).unwrap_or(50) as f32 / 100.0;
                Self::FadeToColor {
                    color: obsr_core::video_filters::rgba_from_obs(c),
                    switch_point: sp.clamp(0.01, 0.99),
                }
            }
            "wipe_transition" => Self::LumaWipe {
                image: s
                    .get("luma_image")
                    .and_then(|v| v.as_str())
                    .unwrap_or("linear-h.png")
                    .to_string(),
                softness: s
                    .get("luma_softness")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.03) as f32,
                invert: s
                    .get("luma_invert")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            },
            "obs_stinger_transition" => {
                let path = s
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if path.is_empty() {
                    return None;
                }
                // the cut point is resolved against the video length in Engine::transition_to
                let matte = s
                    .get("track_matte_enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    .then(|| {
                        (
                            s.get("track_matte_layout")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(0)
                                .clamp(0, 3) as u8,
                            s.get("track_matte_path")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            s.get("invert_matte")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false),
                        )
                    });
                Self::Stinger {
                    path,
                    point: 0.5,
                    matte,
                }
            }
            _ => return None,
        })
    }
}

/// libobs cubic_ease_in_out, used by slide/swipe.
pub fn cubic_ease_in_out(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        let f = 2.0 * t - 2.0;
        0.5 * f * f * f + 1.0
    }
}

struct Target {
    tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
    /// BGRA8 targets also get an sRGB view: blending in linear light
    /// (OBS' default blend method)
    rtv_srgb: Option<ID3D11RenderTargetView>,
    w: u32,
    h: u32,
}

impl Target {
    fn new(dev: &Device, w: u32, h: u32, fmt: DXGI_FORMAT) -> Result<Self> {
        Self::make(dev, w, h, fmt, false)
    }

    /// Canvas targets: BGRA8 canvases get an extra sRGB render-target view.
    fn canvas(dev: &Device, w: u32, h: u32, fmt: DXGI_FORMAT) -> Result<Self> {
        Self::make(dev, w, h, fmt, true)
    }

    fn make(dev: &Device, w: u32, h: u32, fmt: DXGI_FORMAT, srgb: bool) -> Result<Self> {
        let bind = D3D11_BIND_FLAG(D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0);
        if !srgb || fmt != DXGI_FORMAT_B8G8R8A8_UNORM {
            let tex = dev.texture(w, h, fmt, bind)?;
            return Ok(Self {
                rtv: dev.rtv(&tex)?,
                srv: dev.srv(&tex)?,
                rtv_srgb: None,
                tex,
                w,
                h,
            });
        }
        let tex = dev.texture(w, h, DXGI_FORMAT_B8G8R8A8_TYPELESS, bind)?;
        let rtv_as = |f: DXGI_FORMAT| -> Result<ID3D11RenderTargetView> {
            let d = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: f,
                ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            let mut v = None;
            unsafe { dev.device.CreateRenderTargetView(&tex, Some(&d), Some(&mut v))? };
            Ok(v.unwrap())
        };
        let rtv = rtv_as(DXGI_FORMAT_B8G8R8A8_UNORM)?;
        let rtv_srgb = rtv_as(DXGI_FORMAT_B8G8R8A8_UNORM_SRGB)?;
        let sd = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            ViewDimension: windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                },
            },
        };
        let mut srv = None;
        unsafe { dev.device.CreateShaderResourceView(&tex, Some(&sd), Some(&mut srv))? };
        Ok(Self {
            rtv,
            srv: srv.unwrap(),
            rtv_srgb: Some(rtv_srgb),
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

struct StaticTex {
    srv: ID3D11ShaderResourceView,
    _tex: ID3D11Texture2D,
}

/// NVIDIA greenscreen per filter stage: RGBA copy of the input, A8 mask,
/// the effect (None after a failure), frame counter.
struct NvState {
    input: Target,
    _mask: ID3D11Texture2D,
    mask_srv: ID3D11ShaderResourceView,
    fx: Option<crate::nvfx::Greenscreen>,
    mode: u32,
    frame: u32,
}

/// NVIDIA blur per filter stage: input copy, blurred output, mask, effect.
struct NvBlurState {
    input: Target,
    _out: ID3D11Texture2D,
    out_srv: ID3D11ShaderResourceView,
    _mask: ID3D11Texture2D,
    mask_srv: ID3D11ShaderResourceView,
    fx: Option<crate::nvfx::Blur>,
    background: bool,
    strength: f32,
}

struct FilterTargets {
    /// deinterlacing: (previous frame, last frame, render counter) per stage
    deint: HashMap<usize, (Target, Target, u64)>,
    nv: HashMap<usize, NvState>,
    nvb: HashMap<usize, NvBlurState>,
    stages: Vec<Target>,
    used: bool,
    /// Delay filters: (time, copy of the input) per stage index.
    delayed: HashMap<usize, std::collections::VecDeque<(f32, Target)>>,
    /// Recycled delay frames (MEMORY: reused instead of reallocated).
    pool: Vec<Target>,
}

struct Shaders {
    vs_item: ID3D11VertexShader,
    vs_full: ID3D11VertexShader,
    vs_pass: ID3D11VertexShader,
    ps_item: ID3D11PixelShader,
    ps_copy: ID3D11PixelShader,
    ps_hdr_preview: ID3D11PixelShader,
    ps_preview_scrgb: ID3D11PixelShader,
    ps_solid: ID3D11PixelShader,
    ps_scrgb_sdr: ID3D11PixelShader,
    ps_y_hdr: ID3D11PixelShader,
    ps_uv_hdr: ID3D11PixelShader,
    ps_copy_a: ID3D11PixelShader,
    ps_copy_wrap: ID3D11PixelShader,
    ps_y: ID3D11PixelShader,
    ps_uv: ID3D11PixelShader,
    ps_color_matrix: ID3D11PixelShader,
    ps_chroma: ID3D11PixelShader,
    ps_color_key: ID3D11PixelShader,
    ps_luma_key: ID3D11PixelShader,
    ps_lut: ID3D11PixelShader,
    ps_deinterlace: ID3D11PixelShader,
    ps_matte: ID3D11PixelShader,
    ps_resample: ID3D11PixelShader,
    ps_nvmask: ID3D11PixelShader,
    ps_nvblur: ID3D11PixelShader,
    ps_sharp: ID3D11PixelShader,
    ps_mask: ID3D11PixelShader,
    ps_transition: ID3D11PixelShader,
    ps_luma_wipe: ID3D11PixelShader,
}

/// OBS' Settings → Advanced → Video: color space and range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ColorSpace {
    Rec601,
    #[default]
    Rec709,
    /// sRGB uses the Rec. 709 matrix (OBS: same primaries, sRGB transfer)
    Srgb,
    /// Rec. 2100 (PQ) / (HLG): HDR, 10-bit (P010) output
    Rec2100Pq,
    Rec2100Hlg,
}

/// HDR canvas settings ([Video] SdrWhiteLevel, HdrNominalPeakLevel).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HdrMode {
    pub pq: bool,
    pub sdr_white: f32,
    pub peak: f32,
}

impl ColorSpace {
    pub fn from_obs(s: &str) -> Self {
        match s {
            "601" => Self::Rec601,
            "sRGB" => Self::Srgb,
            "2100PQ" => Self::Rec2100Pq,
            "2100HLG" => Self::Rec2100Hlg,
            _ => Self::Rec709,
        }
    }
    /// ffmpeg -colorspace / -color_primaries / -color_trc names
    pub fn ffmpeg_names(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Rec601 => ("smpte170m", "smpte170m", "smpte170m"),
            Self::Rec709 => ("bt709", "bt709", "bt709"),
            Self::Srgb => ("bt709", "bt709", "iec61966-2-1"),
            Self::Rec2100Pq => ("bt2020nc", "bt2020", "smpte2084"),
            Self::Rec2100Hlg => ("bt2020nc", "bt2020", "arib-std-b67"),
        }
    }
    pub fn is_hdr(self) -> bool {
        matches!(self, Self::Rec2100Pq | Self::Rec2100Hlg)
    }
}

fn yuv_params(cs: ColorSpace, full: bool) -> PassCb {
    let (kr, kb) = match cs {
        ColorSpace::Rec601 => (0.299f32, 0.114f32),
        _ => (0.2126, 0.0722),
    };
    let kg = 1.0 - kr - kb;
    let (ys, uvs, yo) = if full {
        (1.0, 1.0, 0.0)
    } else {
        (219.0 / 255.0, 224.0 / 255.0, 16.0 / 255.0)
    };
    let mut cb = PassCb::default();
    cb.fp[0] = [kr, kg, kb, ys];
    cb.fp[1] = [-0.5 * kr / (1.0 - kb), -0.5 * kg / (1.0 - kb), 0.5, uvs];
    cb.fp[2] = [0.5, -0.5 * kg / (1.0 - kr), -0.5 * kb / (1.0 - kr), yo];
    cb
}

pub struct Compositor {
    color: PassCb,
    /// Some = HDR canvas (linear scRGB in RGBA16F) and P010 output
    hdr: Option<HdrMode>,
    /// HDR preview window: swap chain, its window and size
    /// sRGB view of the canvas last returned by canvas_target
    cur_srgb_rtv: Option<ID3D11RenderTargetView>,
    hdr_preview: Option<(
        windows::Win32::Graphics::Dxgi::IDXGISwapChain1,
        isize,
        u32,
        u32,
    )>,
    /// scRGB sources converted to SDR before their filters
    pre_sdr: HashMap<String, Target>,
    /// SDR white of HDR displays (nits), for scRGB captures on an SDR canvas
    display_white: f32,
    /// 0 bilinear, 1 bicubic, 2 lanczos, 3 area (output downscale)
    scale_mode: u32,
    scaled: Option<Target>,
    dev: Device,
    sh: Shaders,
    cb: ID3D11Buffer,
    pass_cb: ID3D11Buffer,
    linear: ID3D11SamplerState,
    point: ID3D11SamplerState,
    wrap: ID3D11SamplerState,
    blends: HashMap<u8, ID3D11BlendState>,
    no_blend: ID3D11BlendState,
    raster: ID3D11RasterizerState,
    srv_cache: HashMap<usize, (ID3D11Texture2D, ID3D11ShaderResourceView)>,
    pub canvas: (u32, u32),
    pub output: (u32, u32),
    program: Target,
    studio: Option<Target>,
    multiview: Option<Target>,
    trans: Option<(Target, Target)>,
    out_y: Target,
    out_uv: Target,
    readback: Option<Readback>,
    /// NV12 texture for texture encoders (NVENC), created on demand.
    nv12: Option<(
        ID3D11Texture2D,
        ID3D11RenderTargetView,
        ID3D11RenderTargetView,
    )>,
    previews: HashMap<Canvas, (Target, ID3D11Texture2D)>,
    view: Option<Target>,
    filters: HashMap<String, FilterTargets>,
    images: HashMap<String, Option<StaticTex>>,
    /// Directory holding luma_wipes/*.png
    pub data_dir: std::path::PathBuf,
}

impl Compositor {
    pub fn new(dev: &Device, canvas: (u32, u32), output: (u32, u32)) -> Result<Self> {
        let d = &dev.device;
        let vs = |e: &str| -> Result<ID3D11VertexShader> {
            let code = compile(SHADERS, e, "vs_5_0")?;
            let mut s = None;
            unsafe { d.CreateVertexShader(&code, None, Some(&mut s))? };
            Ok(s.unwrap())
        };
        let ps = |e: &str| -> Result<ID3D11PixelShader> {
            let code = compile(SHADERS, e, "ps_5_0")?;
            let mut s = None;
            unsafe { d.CreatePixelShader(&code, None, Some(&mut s))? };
            Ok(s.unwrap())
        };
        let buffer = |size: usize| -> Result<ID3D11Buffer> {
            let mut b = None;
            unsafe {
                d.CreateBuffer(
                    &D3D11_BUFFER_DESC {
                        ByteWidth: size as u32,
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(&mut b),
                )?
            };
            Ok(b.unwrap())
        };
        let sampler =
            |f: D3D11_FILTER, mode: D3D11_TEXTURE_ADDRESS_MODE| -> Result<ID3D11SamplerState> {
                let mut s = None;
                unsafe {
                    d.CreateSamplerState(
                        &D3D11_SAMPLER_DESC {
                            Filter: f,
                            AddressU: mode,
                            AddressV: mode,
                            AddressW: mode,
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
        let sh = Shaders {
            vs_item: vs("vs_item")?,
            vs_full: vs("vs_full")?,
            vs_pass: vs("vs_pass")?,
            ps_item: ps("ps_item")?,
            ps_copy: ps("ps_copy")?,
            ps_hdr_preview: ps("ps_hdr_preview")?,
            ps_preview_scrgb: ps("ps_preview_scrgb")?,
            ps_solid: ps("ps_solid")?,
            ps_scrgb_sdr: ps("ps_scrgb_sdr")?,
            ps_y_hdr: ps("ps_y_hdr")?,
            ps_uv_hdr: ps("ps_uv_hdr")?,
            ps_copy_a: ps("ps_copy_a")?,
            ps_copy_wrap: ps("ps_copy_wrap")?,
            ps_y: ps("ps_y")?,
            ps_uv: ps("ps_uv")?,
            ps_color_matrix: ps("ps_color_matrix")?,
            ps_chroma: ps("ps_chroma")?,
            ps_color_key: ps("ps_color_key")?,
            ps_luma_key: ps("ps_luma_key")?,
            ps_lut: ps("ps_lut")?,
            ps_deinterlace: ps("ps_deinterlace")?,
            ps_matte: ps("ps_matte")?,
            ps_resample: ps("ps_resample")?,
            ps_nvmask: ps("ps_nvmask")?,
            ps_nvblur: ps("ps_nvblur")?,
            ps_sharp: ps("ps_sharp")?,
            ps_mask: ps("ps_mask")?,
            ps_transition: ps("ps_transition")?,
            ps_luma_wipe: ps("ps_luma_wipe")?,
        };
        let data_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("data")))
            .unwrap_or_else(|| "data".into());
        Ok(Self {
            color: yuv_params(ColorSpace::Rec709, false),
            hdr: None,
            pre_sdr: HashMap::new(),
            hdr_preview: None,
            cur_srgb_rtv: None,
            display_white: 240.0,
            scale_mode: 1,
            scaled: None,
            sh,
            cb: buffer(std::mem::size_of::<ItemCb>())?,
            pass_cb: buffer(std::mem::size_of::<PassCb>())?,
            linear: sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_TEXTURE_ADDRESS_CLAMP)?,
            point: sampler(D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_TEXTURE_ADDRESS_CLAMP)?,
            wrap: sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_TEXTURE_ADDRESS_WRAP)?,
            blends: HashMap::new(),
            no_blend: make_blend(d, None)?,
            raster: raster.unwrap(),
            srv_cache: HashMap::new(),
            canvas,
            output,
            program: Target::canvas(dev, canvas.0, canvas.1, DXGI_FORMAT_B8G8R8A8_UNORM)?,
            studio: None,
            multiview: None,
            trans: None,
            out_y: Target::new(dev, output.0, output.1, DXGI_FORMAT_R8_UNORM)?,
            out_uv: Target::new(
                dev,
                output.0.div_ceil(2),
                output.1.div_ceil(2),
                DXGI_FORMAT_R8G8_UNORM,
            )?,
            readback: None,
            nv12: None,
            previews: HashMap::new(),
            view: None,
            filters: HashMap::new(),
            images: HashMap::new(),
            data_dir,
            dev: dev.clone(),
        })
    }

    fn srv_for(&mut self, t: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
        let key = t.as_raw() as usize;
        if let Some((_, s)) = self.srv_cache.get(&key) {
            return Ok(s.clone());
        }
        let s = self.dev.srv(t)?;
        self.srv_cache.insert(key, (t.clone(), s.clone()));
        Ok(s)
    }

    /// Drop cached views / filter targets for things no longer drawn.
    pub fn trim_cache(&mut self, live: &[ID3D11Texture2D]) {
        self.filters
            .retain(|_, f| std::mem::replace(&mut f.used, false));
        let live_keys: Vec<String> = self.filters.keys().cloned().collect();
        self.pre_sdr.retain(|k, _| live_keys.contains(k));
        let mut keep: Vec<usize> = live.iter().map(|t| t.as_raw() as usize).collect();
        for ft in self.filters.values() {
            keep.extend(ft.stages.iter().map(|s| s.tex.as_raw() as usize));
        }
        self.srv_cache.retain(|k, _| keep.contains(k));
    }

    fn blend_state(&mut self, b: BlendType, premultiplied: bool) -> Result<ID3D11BlendState> {
        let premul = premultiplied && b == BlendType::Normal;
        let key = b as u8 + if premul { 100 } else { 0 };
        if let Some(s) = self.blends.get(&key) {
            return Ok(s.clone());
        }
        let s = make_blend_ext(&self.dev.device, Some(b), premul)?;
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

    /// Canvas texture format: RGBA16F (linear) in HDR, BGRA8 otherwise.
    fn canvas_fmt(&self) -> DXGI_FORMAT {
        if self.hdr.is_some() {
            DXGI_FORMAT_R16G16B16A16_FLOAT
        } else {
            DXGI_FORMAT_B8G8R8A8_UNORM
        }
    }

    fn canvas_target(
        &mut self,
        c: Canvas,
    ) -> Result<(ID3D11RenderTargetView, ID3D11ShaderResourceView)> {
        let (w, h) = self.canvas;
        let cf = self.canvas_fmt();
        let t = match c {
            Canvas::Program => &self.program,
            Canvas::Studio => {
                if self.studio.is_none() {
                    self.studio = Some(Target::canvas(&self.dev, w, h, cf)?);
                }
                self.studio.as_ref().unwrap()
            }
            Canvas::View => {
                if self.view.is_none() {
                    self.view = Some(Target::canvas(&self.dev, w, h, cf)?);
                }
                self.view.as_ref().unwrap()
            }
            Canvas::Multiview => {
                if self.multiview.is_none() {
                    self.multiview = Some(Target::canvas(&self.dev, w, h, cf)?);
                }
                self.multiview.as_ref().unwrap()
            }
            Canvas::TransA | Canvas::TransB => {
                if self.trans.is_none() {
                    self.trans = Some((
                        Target::canvas(&self.dev, w, h, cf)?,
                        Target::canvas(&self.dev, w, h, cf)?,
                    ));
                }
                let tr = self.trans.as_ref().unwrap();
                if c == Canvas::TransA {
                    &tr.0
                } else {
                    &tr.1
                }
            }
        };
        self.cur_srgb_rtv = t.rtv_srgb.clone();
        Ok((t.rtv.clone(), t.srv.clone()))
    }

    /// MEMORY: free the studio-mode canvas when studio mode is off.
    pub fn release_studio(&mut self) {
        self.studio = None;
        self.previews.remove(&Canvas::Studio);
    }
    /// MEMORY: free the view canvas when no projector/screenshot needs it.
    pub fn release_view(&mut self) {
        self.view = None;
        self.previews.remove(&Canvas::View);
    }
    pub fn canvas_size(&self) -> (u32, u32) {
        self.canvas
    }
    /// MEMORY: free the multiview canvas when no multiview is open.
    pub fn release_multiview(&mut self) {
        self.multiview = None;
        self.previews.remove(&Canvas::Multiview);
    }
    /// MEMORY: free transition canvases when no transition runs.
    pub fn release_transition(&mut self) {
        self.trans = None;
    }

    /// render_main_texture: draw scene items bottom-to-top onto a canvas.
    pub fn render_scene(&mut self, canvas: Canvas, items: &[DrawItem]) -> Result<()> {
        self.draw_items(canvas, items, true)
    }

    /// Draw on top of what the canvas already holds (stinger over the matte mix).
    pub fn draw_over(&mut self, canvas: Canvas, items: &[DrawItem]) -> Result<()> {
        self.draw_items(canvas, items, false)
    }

    /// Track matte: Program = lerp(TransA, TransB, luma(matte)); `uv` =
    /// (u0, v0, du, dv) of the matte inside its texture.
    pub fn stinger_matte(
        &mut self,
        matte: &ID3D11Texture2D,
        uv: [f32; 4],
        invert: bool,
    ) -> Result<()> {
        let (_, a) = self.canvas_target(Canvas::TransA)?;
        let (_, b) = self.canvas_target(Canvas::TransB)?;
        let (rtv, _) = self.canvas_target(Canvas::Program)?;
        let m = self.srv_for(matte)?;
        let mut cb = PassCb::default();
        cb.fp[0] = uv;
        cb.fp[1] = [if invert { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0];
        let vs = self.sh.vs_full.clone();
        let (w, h) = self.canvas;
        self.pass(
            &vs,
            &self.sh.ps_matte.clone(),
            &[Some(a), Some(b), Some(m)],
            &rtv,
            w,
            h,
            Some(&cb),
        );
        Ok(())
    }

    fn draw_items(&mut self, canvas: Canvas, items: &[DrawItem], clear: bool) -> Result<()> {
        let ctx = self.dev.context.clone();
        let (rtv, _) = self.canvas_target(canvas)?;
        let srgb_rtv = self.cur_srgb_rtv.clone();
        if clear {
            unsafe { ctx.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 1.0]) };
        }
        self.set_target(&rtv, self.canvas.0, self.canvas.1);
        let mut bound_srgb = false;
        unsafe {
            ctx.VSSetShader(&self.sh.vs_item, None);
            ctx.PSSetShader(&self.sh.ps_item, None);
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
        }
        for it in items {
            // OBS' default blend method blends in linear light (sRGB view);
            // "sRGB オフ" blends the stored (gamma) values
            let linear = it.srgb && srgb_rtv.is_some() && self.hdr.is_none();
            if linear != bound_srgb {
                let r = if linear { srgb_rtv.as_ref().unwrap() } else { &rtv };
                unsafe { ctx.OMSetRenderTargets(Some(&[Some(r.clone())]), None) };
                bound_srgb = linear;
            }
            let (w, h, srv, mode, color) = match &it.source {
                DrawSource::Texture {
                    texture,
                    width,
                    height,
                } => {
                    let mode = if it.alpha == AlphaMode::Opaque {
                        2.0
                    } else {
                        0.0
                    };
                    (
                        *width,
                        *height,
                        Some(self.srv_for(texture)?),
                        mode,
                        [0.0; 4],
                    )
                }
                DrawSource::Color {
                    rgba,
                    width,
                    height,
                } => (*width, *height, None, 1.0, *rgba),
            };
            if w == 0 || h == 0 {
                continue;
            }
            let c = it.crop;
            let qw = w.saturating_sub(c.left + c.right).max(1);
            let qh = h.saturating_sub(c.top + c.bottom).max(1);
            let (tw, th, scrgb) = match &it.source {
                DrawSource::Texture { texture, .. } => {
                    let (a, b, f) = texture_size(texture);
                    (a as f32, b as f32, f == DXGI_FORMAT_R16G16B16A16_FLOAT)
                }
                _ => (w as f32, h as f32, false),
            };
            // (a float canvas texture drawn into an HDR canvas is already linear:
            // "scRGB" then means "no conversion", which is right)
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
                canvas: [self.canvas.0 as f32, self.canvas.1 as f32, mode, it.opacity],
                color,
                misc: [
                    if it.srgb && srgb_rtv.is_some() && self.hdr.is_none() { 1.0 } else { 0.0 },
                    0.0,
                    0.0,
                    0.0,
                ],
                hdr: [
                    if self.hdr.is_some() { 1.0 } else { 0.0 },
                    if scrgb { 1.0 } else { 0.0 },
                    self.hdr.map(|h| h.sdr_white).unwrap_or(300.0) / 80.0,
                    80.0 / self.display_white,
                ],
            };
            let blend = self.blend_state(it.blend, it.alpha == AlphaMode::Premultiplied)?;
            let samp = if it.filter == ScaleFilter::Point {
                &self.point
            } else {
                &self.linear
            };
            unsafe {
                ctx.UpdateSubresource(&self.cb, 0, None, &cbd as *const _ as _, 0, 0);
                ctx.PSSetShaderResources(0, Some(&[srv]));
                ctx.PSSetSamplers(0, Some(&[Some(samp.clone())]));
                ctx.OMSetBlendState(&blend, None, 0xffff_ffff);
                ctx.Draw(4, 0);
            }
        }
        unsafe { ctx.PSSetShaderResources(0, Some(&[None])) };
        Ok(())
    }

    /// Full-target pass from `srcs` (t0, t1, t2) into `rtv`.
    #[allow(clippy::too_many_arguments)]
    fn pass(
        &self,
        vs: &ID3D11VertexShader,
        ps: &ID3D11PixelShader,
        srcs: &[Option<ID3D11ShaderResourceView>],
        rtv: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
        cb: Option<&PassCb>,
    ) {
        let ctx = &self.dev.context;
        self.set_target(rtv, w, h);
        unsafe {
            if let Some(cb) = cb {
                ctx.UpdateSubresource(&self.pass_cb, 0, None, cb as *const _ as _, 0, 0);
            }
            ctx.VSSetConstantBuffers(1, Some(&[Some(self.pass_cb.clone())]));
            ctx.PSSetConstantBuffers(1, Some(&[Some(self.pass_cb.clone())]));
            ctx.VSSetShader(vs, None);
            ctx.PSSetShader(ps, None);
            ctx.PSSetShaderResources(0, Some(srcs));
            ctx.PSSetSamplers(
                0,
                Some(&[Some(self.linear.clone()), Some(self.wrap.clone())]),
            );
            ctx.OMSetBlendState(&self.no_blend, None, 0xffff_ffff);
            ctx.Draw(4, 0);
            let nulls: Vec<Option<ID3D11ShaderResourceView>> = vec![None; srcs.len()];
            ctx.PSSetShaderResources(0, Some(&nulls));
        }
    }

    /// Load (and cache) an image file as an RGBA texture.
    fn image(&mut self, path: &str) -> Option<ID3D11ShaderResourceView> {
        if !self.images.contains_key(path) {
            let t = load_image_texture(&self.dev, std::path::Path::new(path)).and_then(
                |(tex, _, _)| {
                    self.dev
                        .srv(&tex)
                        .ok()
                        .map(|srv| StaticTex { srv, _tex: tex })
                },
            );
            if t.is_none() {
                log::warn!("image not loaded: {path}");
            }
            self.images.insert(path.to_string(), t);
        }
        self.images
            .get(path)
            .and_then(|t| t.as_ref().map(|t| t.srv.clone()))
    }

    /// LUT texture for a .png (used directly) or a .cube file (baked into
    /// the same 512x512 tiled layout once, cached on disk).
    fn lut(&mut self, path: &str) -> Option<ID3D11ShaderResourceView> {
        if path.is_empty() {
            return None;
        }
        if !path.to_ascii_lowercase().ends_with(".cube") {
            return self.image(path);
        }
        let baked = std::env::temp_dir().join(format!(
            "obsr-lut-{:x}.png",
            path.bytes()
                .fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64)
                    .wrapping_mul(0x100000001b3))
        ));
        if !baked.exists() {
            match std::fs::read_to_string(path)
                .ok()
                .and_then(|t| crate::lut::cube_to_png_tiles(&t))
            {
                Some(img) => {
                    let _ = img.save(&baked);
                }
                None => {
                    log::warn!("LUT not loaded: {path}");
                    return None;
                }
            }
        }
        self.image(&baked.display().to_string())
    }

    /// Run a source's video filter chain. Returns the filtered texture and size.
    pub fn apply_filters(
        &mut self,
        key: &str,
        src: &ID3D11Texture2D,
        w: u32,
        h: u32,
        filters: &[VideoFilter],
        time_s: f32,
    ) -> Result<(ID3D11Texture2D, u32, u32)> {
        let mut sizes = Vec::with_capacity(filters.len());
        let (mut cw, mut ch) = (w, h);
        for f in filters {
            let s = f.output_size(cw, ch);
            sizes.push(s);
            (cw, ch) = s;
        }
        {
            let dev = self.dev.clone();
            let ft = self
                .filters
                .entry(key.to_string())
                .or_insert(FilterTargets {
                    deint: HashMap::new(),
                    nv: HashMap::new(),
                    nvb: HashMap::new(),
                    stages: Vec::new(),
                    used: true,
                    delayed: HashMap::new(),
                    pool: Vec::new(),
                });
            ft.used = true;
            ft.stages.truncate(filters.len());
            for (i, &(sw, shh)) in sizes.iter().enumerate() {
                let ok = ft
                    .stages
                    .get(i)
                    .map(|t| (t.w, t.h) == (sw, shh))
                    .unwrap_or(false);
                if !ok {
                    let t = Target::new(&dev, sw, shh, DXGI_FORMAT_B8G8R8A8_UNORM)?;
                    if i < ft.stages.len() {
                        ft.stages[i] = t;
                    } else {
                        ft.stages.push(t);
                    }
                }
            }
        }
        let mut cur_srv = self.srv_for(src)?;
        // filters work on 8-bit SDR: scRGB (HDR display) captures are converted first
        if texture_size(src).2 == DXGI_FORMAT_R16G16B16A16_FLOAT && !filters.is_empty() {
            let need = self
                .pre_sdr
                .get(key)
                .map(|t| (t.w, t.h) != (w, h))
                .unwrap_or(true);
            if need {
                let t = Target::new(&self.dev, w, h, DXGI_FORMAT_B8G8R8A8_UNORM)?;
                self.pre_sdr.insert(key.to_string(), t);
            }
            let (rtv, srv) = {
                let t = &self.pre_sdr[key];
                (t.rtv.clone(), t.srv.clone())
            };
            let mut cb = PassCb::default();
            cb.fp[0] = [80.0 / self.display_white, 0.0, 0.0, 0.0];
            let vs = self.sh.vs_full.clone();
            let ps = self.sh.ps_scrgb_sdr.clone();
            self.pass(&vs, &ps, &[Some(cur_srv.clone())], &rtv, w, h, Some(&cb));
            cur_srv = srv;
        }
        let (mut iw, mut ih) = (w, h);
        for (i, f) in filters.iter().enumerate() {
            let (rtv, srv, ow, oh) = {
                let t = &self.filters[key].stages[i];
                (t.rtv.clone(), t.srv.clone(), t.w, t.h)
            };
            let mut cb = PassCb::default();
            let (uvm, uva) = f.uv_transform(iw, ih, time_s);
            cb.uvx = [uvm[0], uvm[1], uva[0], uva[1]];
            let mut second: Option<ID3D11ShaderResourceView> = None;
            let mut third: Option<ID3D11ShaderResourceView> = None;
            let ps = match f {
                VideoFilter::NvBlur {
                    strength,
                    background,
                } => {
                    let (dw, dh) = (iw, ih);
                    let dev = self.dev.clone();
                    let need = {
                        let ft = self.filters.get_mut(key).unwrap();
                        ft.nvb
                            .get(&i)
                            .map(|s| (s.input.w, s.input.h, s.background) != (dw, dh, *background))
                            .unwrap_or(true)
                    };
                    if need {
                        let input = Target::new(&dev, dw, dh, DXGI_FORMAT_R8G8B8A8_UNORM)?;
                        let out = dev.texture(
                            dw,
                            dh,
                            DXGI_FORMAT_R8G8B8A8_UNORM,
                            D3D11_BIND_SHADER_RESOURCE,
                        )?;
                        let mask =
                            dev.texture(dw, dh, DXGI_FORMAT_A8_UNORM, D3D11_BIND_SHADER_RESOURCE)?;
                        let out_srv = dev.srv(&out)?;
                        let mask_srv = dev.srv(&mask)?;
                        let fx = match crate::nvfx::Blur::new(
                            &input.tex,
                            &out,
                            background.then_some(&mask),
                            dw,
                            dh,
                            *strength,
                        ) {
                            Ok(fx) => Some(fx),
                            Err(e) => {
                                log::warn!("{e}");
                                None
                            }
                        };
                        self.filters.get_mut(key).unwrap().nvb.insert(
                            i,
                            NvBlurState {
                                input,
                                _out: out,
                                out_srv,
                                _mask: mask,
                                mask_srv,
                                fx,
                                background: *background,
                                strength: *strength,
                            },
                        );
                    }
                    let (in_rtv, has_fx) = {
                        let s = &self.filters[key].nvb[&i];
                        (s.input.rtv.clone(), s.fx.is_some())
                    };
                    if has_fx {
                        let vs = self.sh.vs_pass.clone();
                        let copy = self.sh.ps_copy_a.clone();
                        self.pass(
                            &vs,
                            &copy,
                            &[Some(cur_srv.clone()), None],
                            &in_rtv,
                            dw,
                            dh,
                            None,
                        );
                        let s = self.filters.get_mut(key).unwrap().nvb.get_mut(&i).unwrap();
                        if s.strength != *strength {
                            s.strength = *strength;
                            s.fx.as_mut().unwrap().set_strength(*strength);
                        }
                        if let Err(e) = s.fx.as_mut().unwrap().process() {
                            log::warn!("{e}");
                            s.fx = None;
                        }
                        second = Some(s.out_srv.clone());
                        third = Some(s.mask_srv.clone());
                        cb.fp[0] = [0.0, if *background { 1.0 } else { 0.0 }, 0.0, 0.0];
                        self.sh.ps_nvblur.clone()
                    } else {
                        self.sh.ps_copy_a.clone()
                    }
                }
                VideoFilter::ColorMatrix { gamma, matrix } => {
                    cb.fp[0][0] = *gamma;
                    cb.fm = *matrix;
                    self.sh.ps_color_matrix.clone()
                }
                VideoFilter::ChromaKey {
                    key: k,
                    similarity,
                    smoothness,
                    spill,
                    color,
                } => {
                    cb.fp[0] = [k[0], k[1], *similarity, smoothness.max(1e-4)];
                    cb.fp[1] = [
                        spill.max(1e-4),
                        color.opacity,
                        color.contrast,
                        color.brightness,
                    ];
                    cb.fp[2] = [color.gamma, 1.0 / iw as f32, 1.0 / ih as f32, 0.0];
                    self.sh.ps_chroma.clone()
                }
                VideoFilter::ColorKey {
                    key: k,
                    similarity,
                    smoothness,
                    color,
                } => {
                    cb.fp[0] = [k[0], k[1], k[2], *similarity];
                    cb.fp[1] = [
                        smoothness.max(1e-4),
                        color.opacity,
                        color.contrast,
                        color.brightness,
                    ];
                    cb.fp[2] = [color.gamma, 0.0, 0.0, 0.0];
                    self.sh.ps_color_key.clone()
                }
                VideoFilter::LumaKey {
                    max,
                    min,
                    max_smooth,
                    min_smooth,
                } => {
                    cb.fp[0] = [*max, *min, *max_smooth, *min_smooth];
                    self.sh.ps_luma_key.clone()
                }
                VideoFilter::Sharpness { amount } => {
                    cb.fp[0] = [*amount, 1.0 / iw as f32, 1.0 / ih as f32, 0.0];
                    self.sh.ps_sharp.clone()
                }
                VideoFilter::Scroll { wrap: true, .. } => self.sh.ps_copy_wrap.clone(),
                VideoFilter::Crop { .. }
                | VideoFilter::Scroll { .. }
                | VideoFilter::Scale { .. } => self.sh.ps_copy_a.clone(),
                VideoFilter::Deinterlace { mode, top } => {
                    // the previous frame is kept for yadif / blend 2x; sources
                    // are assumed to update every other canvas frame (30i on a
                    // 60 fps canvas), which also drives the 2x modes' second field
                    let (dw, dh) = (iw, ih);
                    let dev = self.dev.clone();
                    let need = self.filters[key]
                        .deint
                        .get(&i)
                        .map(|d| (d.0.w, d.0.h) != (dw, dh))
                        .unwrap_or(true);
                    if need {
                        let a = Target::new(&dev, dw, dh, DXGI_FORMAT_R8G8B8A8_UNORM)?;
                        let b = Target::new(&dev, dw, dh, DXGI_FORMAT_R8G8B8A8_UNORM)?;
                        self.filters
                            .get_mut(key)
                            .unwrap()
                            .deint
                            .insert(i, (a, b, 0));
                    }
                    let (prev_rtv, prev_srv, last_rtv, last_srv, n) = {
                        let d = self
                            .filters
                            .get_mut(key)
                            .unwrap()
                            .deint
                            .get_mut(&i)
                            .unwrap();
                        d.2 = d.2.wrapping_add(1);
                        (
                            d.0.rtv.clone(),
                            d.0.srv.clone(),
                            d.1.rtv.clone(),
                            d.1.srv.clone(),
                            d.2,
                        )
                    };
                    let vs = self.sh.vs_pass.clone();
                    let copy = self.sh.ps_copy_a.clone();
                    if n % 2 == 1 {
                        self.pass(
                            &vs,
                            &copy,
                            &[Some(last_srv.clone()), None],
                            &prev_rtv,
                            dw,
                            dh,
                            None,
                        );
                    }
                    self.pass(
                        &vs,
                        &copy,
                        &[Some(cur_srv.clone()), None],
                        &last_rtv,
                        dw,
                        dh,
                        None,
                    );
                    second = Some(prev_srv);
                    cb.fp[0] = [
                        *mode as f32,
                        if *top { 0.0 } else { 1.0 },
                        if n % 2 == 0 { 1.0 } else { 0.0 },
                        0.0,
                    ];
                    cb.fp[1] = [dw as f32, dh as f32, 0.0, 0.0];
                    self.sh.ps_deinterlace.clone()
                }
                VideoFilter::NvGreenscreen {
                    mode,
                    threshold,
                    interval,
                } => {
                    let (dw, dh) = (iw, ih);
                    let dev = self.dev.clone();
                    let need = {
                        let ft = self.filters.get_mut(key).unwrap();
                        ft.nv
                            .get(&i)
                            .map(|s| (s.input.w, s.input.h, s.mode) != (dw, dh, *mode))
                            .unwrap_or(true)
                    };
                    if need {
                        let input = Target::new(&dev, dw, dh, DXGI_FORMAT_R8G8B8A8_UNORM)?;
                        let mask =
                            dev.texture(dw, dh, DXGI_FORMAT_A8_UNORM, D3D11_BIND_SHADER_RESOURCE)?;
                        let mut srv = None;
                        unsafe {
                            dev.device
                                .CreateShaderResourceView(&mask, None, Some(&mut srv))?
                        };
                        let fx =
                            match crate::nvfx::Greenscreen::new(&input.tex, &mask, dw, dh, *mode) {
                                Ok(fx) => Some(fx),
                                Err(e) => {
                                    log::warn!("{e}");
                                    None
                                }
                            };
                        self.filters.get_mut(key).unwrap().nv.insert(
                            i,
                            NvState {
                                input,
                                _mask: mask,
                                mask_srv: srv.unwrap(),
                                fx,
                                mode: *mode,
                                frame: 0,
                            },
                        );
                    }
                    let (in_rtv, has_fx) = {
                        let s = &self.filters[key].nv[&i];
                        (s.input.rtv.clone(), s.fx.is_some())
                    };
                    if has_fx {
                        let vs = self.sh.vs_pass.clone();
                        let copy = self.sh.ps_copy_a.clone();
                        self.pass(
                            &vs,
                            &copy,
                            &[Some(cur_srv.clone()), None],
                            &in_rtv,
                            dw,
                            dh,
                            None,
                        );
                        let s = self.filters.get_mut(key).unwrap().nv.get_mut(&i).unwrap();
                        if s.frame % interval.max(&1) == 0 {
                            if let Err(e) = s.fx.as_mut().unwrap().process() {
                                log::warn!("{e}");
                                s.fx = None;
                            }
                        }
                        s.frame = s.frame.wrapping_add(1);
                        second = Some(s.mask_srv.clone());
                        cb.fp[0] = [*threshold, 0.0, 0.0, 0.0];
                        self.sh.ps_nvmask.clone()
                    } else {
                        self.sh.ps_copy_a.clone()
                    }
                }
                VideoFilter::Lut { image, amount } => {
                    second = self.lut(image);
                    cb.fp[0] = [*amount, 0.0, 0.0, 0.0];
                    if second.is_some() {
                        self.sh.ps_lut.clone()
                    } else {
                        self.sh.ps_copy_a.clone()
                    }
                }
                VideoFilter::Delay { ms } => {
                    // keep a copy of this frame, show the one from `ms` ago
                    let dev = self.dev.clone();
                    let vs = self.sh.vs_pass.clone();
                    let copy = self.sh.ps_copy_a.clone();
                    let (dw, dh) = (iw, ih);
                    let frame = {
                        let ft = self.filters.get_mut(key).unwrap();
                        match ft.pool.iter().position(|t| (t.w, t.h) == (dw, dh)) {
                            Some(p) => ft.pool.swap_remove(p),
                            None => Target::new(&dev, dw, dh, DXGI_FORMAT_B8G8R8A8_UNORM)?,
                        }
                    };
                    self.pass(
                        &vs,
                        &copy,
                        &[Some(cur_srv.clone()), None],
                        &frame.rtv,
                        dw,
                        dh,
                        None,
                    );
                    let ft = self.filters.get_mut(key).unwrap();
                    let q = ft.delayed.entry(i).or_default();
                    q.push_back((time_s, frame));
                    let due = time_s - *ms as f32 / 1000.0;
                    while q.len() > 1 && q[1].0 <= due {
                        let (_, old) = q.pop_front().unwrap();
                        ft.pool.push(old);
                    }
                    ft.pool.truncate(4);
                    cur_srv = q.front().map(|f| f.1.srv.clone()).unwrap_or(cur_srv);
                    self.sh.ps_copy_a.clone()
                }
                VideoFilter::Mask {
                    kind, image, color, ..
                } => {
                    second = self.image(image);
                    if second.is_none() {
                        self.sh.ps_copy_a.clone()
                    } else {
                        cb.fp[0] = *color;
                        cb.fp[1][0] = match kind {
                            MaskKind::Alpha => 0.0,
                            MaskKind::Color => 1.0,
                            MaskKind::Multiply => 2.0,
                            MaskKind::Add => 3.0,
                            MaskKind::Subtract => 4.0,
                        };
                        self.sh.ps_mask.clone()
                    }
                }
            };
            let vs = self.sh.vs_pass.clone();
            self.pass(
                &vs,
                &ps,
                &[Some(cur_srv.clone()), second, third],
                &rtv,
                ow,
                oh,
                Some(&cb),
            );
            cur_srv = srv;
            (iw, ih) = (ow, oh);
        }
        let last = self.filters[key]
            .stages
            .last()
            .map(|t| t.tex.clone())
            .unwrap_or_else(|| src.clone());
        Ok((last, iw, ih))
    }

    /// Composite TransA (from) and TransB (to) into the program canvas.
    pub fn transition(&mut self, kind: &TransitionKind, t: f32) -> Result<()> {
        let (_, a) = self.canvas_target(Canvas::TransA)?;
        let (_, b) = self.canvas_target(Canvas::TransB)?;
        let rtv = self.program.rtv.clone();
        let (w, h) = self.canvas;
        let mut cb = PassCb::default();
        let mut luma: Option<ID3D11ShaderResourceView> = None;
        let ps = match kind {
            TransitionKind::Fade => {
                cb.fp[0] = [t, 0.0, 0.0, 0.0];
                self.sh.ps_transition.clone()
            }
            TransitionKind::Slide { dir } => {
                cb.fp[0] = [cubic_ease_in_out(t), 1.0, dir[0], dir[1]];
                self.sh.ps_transition.clone()
            }
            TransitionKind::Swipe { dir, swipe_in } => {
                cb.fp[0] = [cubic_ease_in_out(t), 2.0, dir[0], dir[1]];
                cb.fp[2][3] = if *swipe_in { 1.0 } else { 0.0 };
                self.sh.ps_transition.clone()
            }
            TransitionKind::FadeToColor {
                color,
                switch_point,
            } => {
                cb.fp[0] = [t, 3.0, 0.0, 0.0];
                cb.fp[1] = *color;
                cb.fp[2][0] = *switch_point;
                self.sh.ps_transition.clone()
            }
            TransitionKind::LumaWipe {
                image,
                softness,
                invert,
            } => {
                let path = self.data_dir.join("luma_wipes").join(image);
                luma = self.image(&path.display().to_string());
                cb.fp[0] = [t, 4.0, 0.0, 0.0];
                cb.fp[2] = [0.0, *softness, if *invert { 1.0 } else { 0.0 }, 0.0];
                if luma.is_some() {
                    self.sh.ps_luma_wipe.clone()
                } else {
                    cb.fp[0] = [t, 0.0, 0.0, 0.0]; // image missing: fall back to fade
                    self.sh.ps_transition.clone()
                }
            }
            // drawn by the engine (scene + video overlay), never as a pass
            TransitionKind::Stinger { .. } => return Ok(()),
        };
        let vs = self.sh.vs_full.clone();
        self.pass(&vs, &ps, &[Some(a), Some(b), luma], &rtv, w, h, Some(&cb));
        Ok(())
    }

    /// OBS [Video] ScaleType for the canvas → output scaling.
    pub fn set_scale_type(&mut self, t: &str) {
        self.scale_mode = match t {
            "bilinear" => 0,
            "lanczos" => 2,
            "area" => 3,
            _ => 1,
        };
    }

    /// The program canvas, resampled to the output size when it differs and a
    /// filter other than bilinear is chosen (else the canvas itself).
    fn output_source(&mut self) -> ID3D11ShaderResourceView {
        let (ow, oh) = self.output;
        if self.scale_mode == 0 || (ow, oh) == self.canvas {
            self.scaled = None;
            return self.program.srv.clone();
        }
        if self
            .scaled
            .as_ref()
            .map(|t| (t.w, t.h) != (ow, oh))
            .unwrap_or(true)
        {
            let cf = self.canvas_fmt();
            match Target::new(&self.dev, ow, oh, cf) {
                Ok(t) => self.scaled = Some(t),
                Err(_) => return self.program.srv.clone(),
            }
        }
        let (rtv, srv) = {
            let t = self.scaled.as_ref().unwrap();
            (t.rtv.clone(), t.srv.clone())
        };
        let mut cb = PassCb::default();
        cb.fp[0] = [
            self.canvas.0 as f32,
            self.canvas.1 as f32,
            self.scale_mode as f32,
            0.0,
        ];
        cb.fp[1] = [ow as f32, oh as f32, 0.0, 0.0];
        let vs = self.sh.vs_full.clone();
        let src = self.program.srv.clone();
        self.pass(
            &vs,
            &self.sh.ps_resample.clone(),
            &[Some(src)],
            &rtv,
            ow,
            oh,
            Some(&cb),
        );
        srv
    }

    pub fn set_color(&mut self, cs: ColorSpace, full_range: bool) {
        self.color = yuv_params(cs, full_range);
    }

    /// Switch the canvas between SDR (BGRA8) and HDR (linear RGBA16F, P010
    /// output). All canvases and output surfaces are recreated.
    pub fn set_hdr(&mut self, hdr: Option<HdrMode>) -> Result<()> {
        if let Some(h) = hdr {
            self.color.fp[3] = [if h.pq { 1.0 } else { 2.0 }, h.peak.max(100.0), 0.0, 0.0];
        }
        if hdr.map(|h| h.pq) == self.hdr.map(|h| h.pq) {
            self.hdr = hdr;
            return Ok(());
        }
        self.hdr = hdr;
        let (w, h) = self.canvas;
        let cf = self.canvas_fmt();
        self.program = Target::canvas(&self.dev, w, h, cf)?;
        self.studio = None;
        self.view = None;
        self.multiview = None;
        self.trans = None;
        self.scaled = None;
        self.nv12 = None;
        self.readback = None;
        self.previews.clear();
        let (ow, oh) = self.output;
        let (yf, uvf) = if self.hdr.is_some() {
            (DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM)
        } else {
            (DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM)
        };
        self.out_y = Target::new(&self.dev, ow, oh, yf)?;
        self.out_uv = Target::new(&self.dev, ow.div_ceil(2), oh.div_ceil(2), uvf)?;
        Ok(())
    }

    /// HDR preview (OBS renders the preview in HDR on HDR displays): an FP16
    /// flip-model swap chain in scRGB on the given window. `img` is where the
    /// canvas goes inside the window, `shapes` the overlay (x, y, w, h, rgba in
    /// sRGB 0..1), all in window pixels. `None` releases it.
    pub fn present_hdr_preview(
        &mut self,
        target: Option<(isize, u32, u32)>,
        img: [f32; 4],
        shapes: &[([f32; 4], [f32; 4])],
    ) -> Result<()> {
        let Some((hwnd, w, h)) = target.filter(|t| t.0 != 0 && t.1 > 0 && t.2 > 0) else {
            self.hdr_preview = None;
            return Ok(());
        };
        let fresh = match &self.hdr_preview {
            Some((_, hw, _, _)) if *hw != hwnd => true,
            None => true,
            _ => false,
        };
        unsafe {
            if fresh {
                use windows::Win32::Graphics::Dxgi::*;
                let dxgi: IDXGIDevice = self.dev.device.cast()?;
                let adapter = dxgi.GetAdapter()?;
                let factory: IDXGIFactory2 = adapter.GetParent()?;
                let desc = DXGI_SWAP_CHAIN_DESC1 {
                    Width: w,
                    Height: h,
                    Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                    ..Default::default()
                };
                let sc = factory.CreateSwapChainForHwnd(
                    &self.dev.device,
                    windows::Win32::Foundation::HWND(hwnd as _),
                    &desc,
                    None,
                    None,
                )?;
                if let Ok(sc3) = sc.cast::<IDXGISwapChain3>() {
                    let _ = sc3.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709);
                }
                self.hdr_preview = Some((sc, hwnd, w, h));
            }
            let (sc, _, cw, ch) = self.hdr_preview.as_mut().unwrap();
            if (*cw, *ch) != (w, h) {
                sc.ResizeBuffers(
                    2,
                    w,
                    h,
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                    windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG(0),
                )?;
                *cw = w;
                *ch = h;
            }
            let sc = sc.clone();
            let back: ID3D11Texture2D = sc.GetBuffer(0)?;
            let mut rtv = None;
            self.dev
                .device
                .CreateRenderTargetView(&back, None, Some(&mut rtv))?;
            let rtv = rtv.unwrap();
            let lin = |c: f32| {
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            let white = self.display_white / 80.0;
            // background (OBS' preview background)
            self.dev.context.ClearRenderTargetView(
                &rtv,
                &[lin(0.11) * white, lin(0.11) * white, lin(0.13) * white, 1.0],
            );
            let (_, src) = self.canvas_target(Canvas::Program)?;
            let mut cb = PassCb::default();
            cb.fp[0] = [white, if self.hdr.is_some() { 1.0 } else { 0.0 }, 0.0, 0.0];
            let vs = self.sh.vs_full.clone();
            let ps = self.sh.ps_preview_scrgb.clone();
            self.pass_at(&vs, &ps, &[Some(src)], &rtv, img, &cb);
            let solid = self.sh.ps_solid.clone();
            for (r, c) in shapes {
                let mut cb = PassCb::default();
                cb.fp[0] = [lin(c[0]) * white, lin(c[1]) * white, lin(c[2]) * white, 1.0];
                self.pass_at(&vs, &solid, &[], &rtv, *r, &cb);
            }
            let _ = sc.Present(0, windows::Win32::Graphics::Dxgi::DXGI_PRESENT(0));
        }
        Ok(())
    }

    /// A pass into a sub-rectangle of `rtv` (x, y, w, h).
    fn pass_at(
        &self,
        vs: &ID3D11VertexShader,
        ps: &ID3D11PixelShader,
        srcs: &[Option<ID3D11ShaderResourceView>],
        rtv: &ID3D11RenderTargetView,
        r: [f32; 4],
        cb: &PassCb,
    ) {
        if r[2] <= 0.0 || r[3] <= 0.0 {
            return;
        }
        let ctx = &self.dev.context;
        unsafe {
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: r[0],
                TopLeftY: r[1],
                Width: r[2],
                Height: r[3],
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            ctx.RSSetState(&self.raster);
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.IASetInputLayout(None);
            ctx.UpdateSubresource(&self.pass_cb, 0, None, cb as *const _ as _, 0, 0);
            ctx.VSSetConstantBuffers(1, Some(&[Some(self.pass_cb.clone())]));
            ctx.PSSetConstantBuffers(1, Some(&[Some(self.pass_cb.clone())]));
            ctx.VSSetShader(vs, None);
            ctx.PSSetShader(ps, None);
            if !srcs.is_empty() {
                ctx.PSSetShaderResources(0, Some(srcs));
            }
            ctx.PSSetSamplers(
                0,
                Some(&[Some(self.linear.clone()), Some(self.wrap.clone())]),
            );
            ctx.OMSetBlendState(&self.no_blend, None, 0xffff_ffff);
            ctx.Draw(4, 0);
            if !srcs.is_empty() {
                let nulls: Vec<Option<ID3D11ShaderResourceView>> = vec![None; srcs.len()];
                ctx.PSSetShaderResources(0, Some(&nulls));
            }
        }
    }

    pub fn is_hdr(&self) -> bool {
        self.hdr.is_some()
    }

    /// SDR white level of the HDR display being captured (nits).
    pub fn set_display_white(&mut self, nits: f32) {
        self.display_white = nits.clamp(80.0, 1000.0);
    }

    /// render_convert_texture: scale the program canvas to output size and convert to NV12 planes.
    pub fn convert_output(&mut self) {
        let src = self.output_source();
        let vs = self.sh.vs_full.clone();
        let (y, uv) = (self.out_y.rtv.clone(), self.out_uv.rtv.clone());
        let cb = self.color;
        let (psy, psuv) = if self.hdr.is_some() {
            (self.sh.ps_y_hdr.clone(), self.sh.ps_uv_hdr.clone())
        } else {
            (self.sh.ps_y.clone(), self.sh.ps_uv.clone())
        };
        self.pass(
            &vs,
            &psy,
            &[Some(src.clone())],
            &y,
            self.out_y.w,
            self.out_y.h,
            Some(&cb),
        );
        self.pass(
            &vs,
            &psuv,
            &[Some(src)],
            &uv,
            self.out_uv.w,
            self.out_uv.h,
            Some(&cb),
        );
    }

    /// Render the program canvas straight into an NV12 texture (Y plane via an
    /// R8 view, UV plane via an R8G8 view — same as libobs' gs_texture_create_nv12)
    /// and return it, for NVENC texture encoding. `None` frees it (MEMORY).
    pub fn convert_nv12(&mut self, active: bool) -> Result<Option<ID3D11Texture2D>> {
        if !active {
            self.nv12 = None;
            return Ok(None);
        }
        if self.nv12.is_none() {
            let (w, h) = self.output;
            let hdr = self.hdr.is_some();
            let tex = self.dev.texture(
                w,
                h,
                if hdr {
                    DXGI_FORMAT_P010
                } else {
                    DXGI_FORMAT_NV12
                },
                D3D11_BIND_FLAG(D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0),
            )?;
            let view = |fmt: DXGI_FORMAT| -> Result<ID3D11RenderTargetView> {
                let desc = D3D11_RENDER_TARGET_VIEW_DESC {
                    Format: fmt,
                    ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
                    },
                };
                let mut v = None;
                unsafe {
                    self.dev
                        .device
                        .CreateRenderTargetView(&tex, Some(&desc), Some(&mut v))?
                };
                Ok(v.unwrap())
            };
            let (y, uv) = if hdr {
                (
                    view(DXGI_FORMAT_R16_UNORM)?,
                    view(DXGI_FORMAT_R16G16_UNORM)?,
                )
            } else {
                (view(DXGI_FORMAT_R8_UNORM)?, view(DXGI_FORMAT_R8G8_UNORM)?)
            };
            self.nv12 = Some((tex, y, uv));
        }
        let (tex, y, uv) = self.nv12.clone().unwrap();
        let src = self.output_source();
        let vs = self.sh.vs_full.clone();
        let (w, h) = self.output;
        let cb = self.color;
        let (psy, psuv) = if self.hdr.is_some() {
            (self.sh.ps_y_hdr.clone(), self.sh.ps_uv_hdr.clone())
        } else {
            (self.sh.ps_y.clone(), self.sh.ps_uv.clone())
        };
        self.pass(&vs, &psy, &[Some(src.clone())], &y, w, h, Some(&cb));
        self.pass(
            &vs,
            &psuv,
            &[Some(src)],
            &uv,
            w.div_ceil(2),
            h.div_ceil(2),
            Some(&cb),
        );
        Ok(Some(tex))
    }

    /// NV12 planes as GPU textures (for texture-based encoders).
    pub fn output_textures(&self) -> (&ID3D11Texture2D, &ID3D11Texture2D) {
        (&self.out_y.tex, &self.out_uv.tex)
    }

    /// stage_output_texture + download_frame (reads back the previous frame to avoid stalls).
    pub fn download(&mut self, active: bool, write: impl FnOnce(&[u8], &[u8])) -> Result<()> {
        if !active {
            self.readback = None;
            return Ok(());
        }
        if self.readback.is_none() {
            let (w, h) = self.output;
            let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
            let (yf, uvf) = if self.hdr.is_some() {
                (DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM)
            } else {
                (DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM)
            };
            self.readback = Some(Readback {
                y: [self.dev.staging(w, h, yf)?, self.dev.staging(w, h, yf)?],
                uv: [
                    self.dev.staging(cw, ch, uvf)?,
                    self.dev.staging(cw, ch, uvf)?,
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
        let bpp = if self.hdr.is_some() { 2 } else { 1 };
        let y = map_plane(&ctx, &rb.y[prev], w as usize * bpp, h as usize)?;
        let uv = map_plane(
            &ctx,
            &rb.uv[prev],
            (w.div_ceil(2) * 2) as usize * bpp,
            h.div_ceil(2) as usize,
        )?;
        write(&y, &uv);
        Ok(())
    }

    /// Downscaled RGBA preview of a canvas, `max_w` wide.
    pub fn preview(&mut self, canvas: Canvas, max_w: u32) -> Result<(u32, u32, Vec<u8>)> {
        let pw = max_w.min(self.canvas.0).max(16);
        let ph = ((pw as u64 * self.canvas.1 as u64) / self.canvas.0 as u64).max(9) as u32;
        let ok = self
            .previews
            .get(&canvas)
            .map(|(t, _)| (t.w, t.h) == (pw, ph))
            .unwrap_or(false);
        if !ok {
            let t = Target::new(&self.dev, pw, ph, DXGI_FORMAT_R8G8B8A8_UNORM)?;
            let s = self.dev.staging(pw, ph, DXGI_FORMAT_R8G8B8A8_UNORM)?;
            self.previews.insert(canvas, (t, s));
        }
        let (_, src) = self.canvas_target(canvas)?;
        let (rtv, tex, stage) = {
            let (t, s) = &self.previews[&canvas];
            (t.rtv.clone(), t.tex.clone(), s.clone())
        };
        let vs = self.sh.vs_full.clone();
        if let Some(h) = self.hdr {
            // tonemapped like OBS' SDR preview of an HDR canvas
            let mut cb = PassCb::default();
            cb.fp[0] = [80.0 / h.sdr_white, 0.0, 0.0, 0.0];
            self.pass(
                &vs,
                &self.sh.ps_hdr_preview.clone(),
                &[Some(src)],
                &rtv,
                pw,
                ph,
                Some(&cb),
            );
        } else {
            self.pass(
                &vs,
                &self.sh.ps_copy.clone(),
                &[Some(src)],
                &rtv,
                pw,
                ph,
                None,
            );
        }
        unsafe { self.dev.context.CopyResource(&stage, &tex) };
        let data = map_plane(&self.dev.context, &stage, (pw * 4) as usize, ph as usize)?;
        Ok((pw, ph, data))
    }
}

/// Decode an image file into an RGBA8 texture (image source / mask / luma).
pub fn load_image_texture(
    dev: &Device,
    path: &std::path::Path,
) -> Option<(ID3D11Texture2D, u32, u32)> {
    let img = image::open(path).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    texture_from_rgba(dev, w, h, &img)
}

pub fn texture_from_rgba(
    dev: &Device,
    w: u32,
    h: u32,
    rgba: &[u8],
) -> Option<(ID3D11Texture2D, u32, u32)> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w.max(1),
        Height: h.max(1),
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: rgba.as_ptr() as _,
        SysMemPitch: w * 4,
        SysMemSlicePitch: 0,
    };
    let mut t = None;
    unsafe {
        dev.device
            .CreateTexture2D(&desc, Some(&init), Some(&mut t))
            .ok()?
    };
    Some((t?, w, h))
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

fn make_blend(d: &ID3D11Device, b: Option<BlendType>) -> Result<ID3D11BlendState> {
    make_blend_ext(d, b, false)
}

/// Blend modes as in libobs obs_sceneitem_blend (straight alpha unless `premul`).
fn make_blend_ext(
    d: &ID3D11Device,
    b: Option<BlendType>,
    premul: bool,
) -> Result<ID3D11BlendState> {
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
    if premul {
        rt.SrcBlend = D3D11_BLEND_ONE;
    }
    match b {
        Some(BlendType::Additive) => rt.DestBlend = D3D11_BLEND_ONE,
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

    fn device() -> Option<Device> {
        match Device::new() {
            Ok(d) => Some(d),
            Err(e) if std::env::var_os("OBSR_REQUIRE_D3D").is_none() => {
                eprintln!("no D3D11 device ({e}), skipping");
                None
            }
            Err(e) => panic!("D3D11 device required: {e}"),
        }
    }

    fn color_item(rgba: [f32; 4], w: u32, h: u32) -> DrawItem<'static> {
        DrawItem {
            source: DrawSource::Color {
                rgba,
                width: w,
                height: h,
            },
            transform: Affine2::IDENTITY,
            crop: Crop::default(),
            filter: ScaleFilter::Disable,
            blend: BlendType::Normal,
            srgb: false,
            opacity: 1.0,
            alpha: AlphaMode::Straight,
        }
    }

    /// GPU smoke test: compile shaders, draw, convert to NV12, read back.
    #[test]
    fn renders_and_converts() {
        let Some(dev) = device() else { return };
        let mut comp = Compositor::new(&dev, (64, 32), (64, 32)).expect("shaders compile");
        let item = color_item([1.0, 0.0, 0.0, 1.0], 32, 32);
        let mut got = None;
        for _ in 0..2 {
            comp.render_scene(Canvas::Program, std::slice::from_ref(&item))
                .unwrap();
            comp.convert_output();
            comp.download(true, |y, uv| got = Some((y.to_vec(), uv.to_vec())))
                .unwrap();
        }
        let (y, uv) = got.expect("frame downloaded");
        assert_eq!(y.len(), 64 * 32);
        assert_eq!(uv.len(), 64 * 16);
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
        let (u, v) = (uv[2 * 64 + 4] as i32, uv[2 * 64 + 5] as i32);
        assert!((u - 102).abs() <= 3 && (v - 240).abs() <= 3, "uv {u} {v}");
        let (pw, ph, rgba) = comp.preview(Canvas::Program, 32).unwrap();
        assert_eq!((pw, ph), (32, 16));
        assert!(
            rgba[0] > 240 && rgba[1] < 15 && rgba[2] < 15,
            "preview {:?}",
            &rgba[..4]
        );
    }

    #[test]
    fn renders_into_nv12_texture() {
        let Some(dev) = device() else { return };
        let mut comp = Compositor::new(&dev, (64, 32), (64, 32)).unwrap();
        comp.render_scene(Canvas::Program, &[color_item([1.0, 0.0, 0.0, 1.0], 32, 32)])
            .unwrap();
        let tex = comp.convert_nv12(true).unwrap().unwrap();
        let stage = {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: 64,
                Height: 32,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut t = None;
            unsafe {
                dev.device
                    .CreateTexture2D(&desc, None, Some(&mut t))
                    .unwrap()
            };
            t.unwrap()
        };
        unsafe { dev.context.CopyResource(&stage, &tex) };
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            dev.context
                .Map(&stage, 0, D3D11_MAP_READ, 0, Some(&mut m))
                .unwrap()
        };
        let pitch = m.RowPitch as usize;
        let (y_red, y_black, u, v) = unsafe {
            let p = m.pData as *const u8;
            let uvp = p.add(pitch * 32); // UV plane follows the Y plane
            (
                *p.add(5 * pitch + 4),
                *p.add(5 * pitch + 60),
                *uvp.add(2 * pitch + 4),
                *uvp.add(2 * pitch + 5),
            )
        };
        unsafe { dev.context.Unmap(&stage, 0) };
        assert!(
            (y_red as i32 - 63).abs() <= 2 && (y_black as i32 - 16).abs() <= 2,
            "Y {y_red} {y_black}"
        );
        assert!(
            (u as i32 - 102).abs() <= 3 && (v as i32 - 240).abs() <= 3,
            "UV {u} {v}"
        );
        comp.convert_nv12(false).unwrap();
        assert!(comp.nv12.is_none());
    }

    fn pixel(comp: &mut Compositor, canvas: Canvas, x: usize, y: usize) -> [u8; 4] {
        let w = comp.canvas.0;
        let (pw, _, rgba) = comp.preview(canvas, w).unwrap();
        let i = (y * pw as usize + x) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    #[test]
    fn filters_and_transitions() {
        let Some(dev) = device() else { return };
        let mut comp = Compositor::new(&dev, (32, 32), (32, 32)).unwrap();
        // a green 32x32 texture as source
        let green: Vec<u8> = (0..32 * 32).flat_map(|_| [0u8, 255, 0, 255]).collect();
        let (src, _, _) = texture_from_rgba(&dev, 32, 32, &green).unwrap();
        // chroma key (green by default) -> transparent -> black canvas
        let key = VideoFilter::from_obs("chroma_key_filter_v2", &serde_json::Map::new()).unwrap();
        let (t, w, h) = comp.apply_filters("s", &src, 32, 32, &[key], 0.0).unwrap();
        comp.render_scene(
            Canvas::Program,
            &[DrawItem {
                source: DrawSource::Texture {
                    texture: &t,
                    width: w,
                    height: h,
                },
                ..color_item([0.0; 4], 0, 0)
            }],
        )
        .unwrap();
        let p = pixel(&mut comp, Canvas::Program, 16, 16);
        assert!(p[1] < 10, "keyed out: {p:?}");
        // crop to 16x32
        let crop = VideoFilter::from_obs(
            "crop_filter",
            serde_json::json!({"right": 16}).as_object().unwrap(),
        )
        .unwrap();
        let (_, w, h) = comp
            .apply_filters("s2", &src, 32, 32, &[crop], 0.0)
            .unwrap();
        assert_eq!((w, h), (16, 32));
        // slide halfway: left half shows A (green) moving out, right half B (blue) coming in
        comp.render_scene(Canvas::TransA, &[color_item([0.0, 1.0, 0.0, 1.0], 32, 32)])
            .unwrap();
        comp.render_scene(Canvas::TransB, &[color_item([0.0, 0.0, 1.0, 1.0], 32, 32)])
            .unwrap();
        comp.transition(&TransitionKind::Slide { dir: [1.0, 0.0] }, 0.5)
            .unwrap();
        let l = pixel(&mut comp, Canvas::Program, 4, 16);
        let r = pixel(&mut comp, Canvas::Program, 28, 16);
        assert!(l[1] > 200 && r[2] > 200, "slide {l:?} {r:?}");
        comp.transition(&TransitionKind::Fade, 0.5).unwrap();
        let m = pixel(&mut comp, Canvas::Program, 16, 16);
        assert!(
            (m[1] as i32 - 128).abs() < 8 && (m[2] as i32 - 128).abs() < 8,
            "fade {m:?}"
        );
        comp.release_transition();
        assert!(comp.trans.is_none());
    }
}
