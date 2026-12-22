//! Scene compositor and output conversion on D3D11.
//! Port (by behaviour) of libobs/obs-video.c render_main_texture /
//! render_convert_texture / stage_output_texture, plus scene item drawing
//! from obs-scene.c.
//!
//! MEMORY: GPU->CPU readback surfaces (NV12, double buffered like libobs'
//! NUM_TEXTURES) are created only while a raw consumer is active, and dropped
//! when it stops. The preview is downscaled on the GPU before readback.

use crate::d3d::{compile, Device};
use obsr_core::color::{ColorSpace, Plane, PlaneKind, VideoColor};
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
    float4 misc;     // x: 1 force opaque / 2 premultiplied, y: deinterlace mode, z: field (0 top / 1 bottom), w: HDR canvas multiplier
    float4 hdr0;     // x: HDR (scRGB) source, y: tonemap 0 default / 1 Reinhard / 2 maxRGB, z: SDR white / 80, w: input max / 80
    float4 hdr1;     // x: output max / 80, y: HDR canvas
    float4 samp4;    // x: 2 bicubic / 3 lanczos (libobs bicubic_scale / lanczos_scale.effect),
                     // z: 0 filter pass / 1 as is / 2 linear light / 3 linear light, alpha applied to the encoded color
};
// output conversion (libobs format_conversion.effect)
cbuffer Conv : register(b1) {
    float4 row_y; float4 row_u; float4 row_v;
    float4 convp;    // x: 0 SDR canvas / 1 PQ / 2 HLG, y: SDR white / 80, z: HDR nominal peak
};

float3 srgb_to_linear(float3 c) {
    c = max(c, 0.0);
    return c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4);
}
float3 linear_to_srgb(float3 c) {
    c = saturate(c);
    return c <= 0.0031308 ? c * 12.92 : 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}
float3 reinhard(float3 x) {
    return x / (x + 1.0);
}
// maxRGB tone mapping (hdr-tonemap-filter "HDR: maxRGB"): extended Reinhard
// on the brightest channel from the input to the output peak.
float3 maxrgb_eetf(float3 l, float in_max, float out_max) {
    float m = max(max(l.r, l.g), l.b);
    if (m <= 0.0 || in_max <= out_max)
        return l;
    float x = m / out_max;
    float w = in_max / out_max;
    float y = x * (1.0 + x / (w * w)) / (1.0 + x);
    return l * (y * out_max / m);
}
float3 rec709_to_rec2020(float3 c) {
    return float3(dot(c, float3(0.6274, 0.3293, 0.0433)),
                  dot(c, float3(0.0691, 0.9195, 0.0114)),
                  dot(c, float3(0.0164, 0.0880, 0.8956)));
}
float3 pq_oetf(float3 nits) {
    float3 y = pow(saturate(nits / 10000.0), 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y), 78.84375);
}
float3 hlg_oetf(float3 e) {
    e = max(e, 0.0);
    return e <= 1.0 / 12.0 ? sqrt(3.0 * e) : 0.17883277 * log(12.0 * e - 0.28466892) + 0.55991073;
}
// canvas value -> non-linear R'G'B' of the output color space
float3 encode_out(float3 c) {
    if (convp.x < 0.5)
        return c;
    float3 nits = rec709_to_rec2020(max(c, 0.0) * 80.0);
    if (convp.x < 1.5)
        return pq_oetf(nits);
    // Rec. 2100 HLG: inverse OOTF for a display of the nominal peak
    float lw = convp.z;
    float gamma = 1.2 + 0.42 * log10(lw / 1000.0);
    float yd = max(dot(nits, float3(0.2627, 0.6780, 0.0593)), 1e-6);
    float3 e = (nits / lw) * pow(yd / lw, (1.0 - gamma) / gamma);
    return hlg_oetf(e);
}
// canvas value -> SDR sRGB for the preview / RGB output
float3 to_sdr(float3 c) {
    return convp.x < 0.5 ? c : linear_to_srgb(c / convp.y);
}
Texture2D tex : register(t0);
Texture2D lumatex : register(t1);
SamplerState samp : register(s0);
Texture2D masktex : register(t2);
Texture2D cluttex : register(t3);
Texture2D prevtex : register(t4);

// OBS 512x512 png LUT: 64 levels, 8x8 tiles of 64x64 (blue selects the tile)
float3 clut_lookup(float3 rgb) {
    float b = saturate(rgb.b) * 63.0;
    float b0 = floor(b), b1 = min(b0 + 1.0, 63.0);
    float2 inner = (saturate(rgb.rg) * 63.0 + 0.5) / 512.0;
    float2 t0 = float2(fmod(b0, 8.0), floor(b0 / 8.0)) / 8.0 + inner;
    float2 t1 = float2(fmod(b1, 8.0), floor(b1 / 8.0)) / 8.0 + inner;
    return lerp(cluttex.SampleLevel(samp, t0, 0).rgb, cluttex.SampleLevel(samp, t1, 0).rgb, b - b0);
}

// Yadif (libobs/data/deinterlace_yadif.effect): edge-directed spatial
// prediction clamped by the temporal difference against the previous frame.
float4 ld(Texture2D t, float2 uv, float dx, float drow, float th, float tw) {
    return t.SampleLevel(samp, uv + float2(dx * tw, drow * th), 0);
}
float4 yadif(float2 here, float th, float tw) {
    float4 c = ld(tex, here, 0, -1, th, tw);
    float4 e = ld(tex, here, 0, 1, th, tw);
    float4 p0 = ld(prevtex, here, 0, 0, th, tw);
    float4 n0 = ld(tex, here, 0, 0, th, tw);
    float4 d = (p0 + n0) * 0.5;
    float4 td0 = abs(p0 - n0);
    float4 td1 = (abs(ld(prevtex, here, 0, -1, th, tw) - c) + abs(ld(prevtex, here, 0, 1, th, tw) - e)) * 0.5;
    float4 diff = max(td0 * 0.5, td1);
    float4 spred = (c + e) * 0.5;
    float score = dot(abs(ld(tex, here, -1, -1, th, tw) - ld(tex, here, -1, 1, th, tw)) + abs(c - e)
                    + abs(ld(tex, here, 1, -1, th, tw) - ld(tex, here, 1, 1, th, tw)), 1);
    [unroll] for (int k = -1; k <= 1; k += 2) {
        float s2 = dot(abs(ld(tex, here, k - 1, -1, th, tw) - ld(tex, here, -k - 1, 1, th, tw))
                     + abs(ld(tex, here, k, -1, th, tw) - ld(tex, here, -k, 1, th, tw))
                     + abs(ld(tex, here, k + 1, -1, th, tw) - ld(tex, here, -k + 1, 1, th, tw)), 1);
        if (s2 < score) {
            score = s2;
            spred = (ld(tex, here, k, -1, th, tw) + ld(tex, here, -k, 1, th, tw)) * 0.5;
        }
    }
    return clamp(spred, d - diff, d + diff);
}

// Port of libobs/data/deinterlace_*.effect (discard / retro / blend /
// linear / yadif).
// bicubic_scale.effect weight4 (B=0, C=0.75)
float4 bc_weight4(float x) {
    return float4(
        ((-0.75 * x + 1.5) * x - 0.75) * x,
        (1.25 * x - 2.25) * x * x + 1.0,
        ((-1.25 * x + 1.5) * x + 0.75) * x,
        (0.75 * x - 0.75) * x * x);
}
float4 sample_bicubic(float2 uv) {
    float w, h;
    tex.GetDimensions(w, h);
    float2 dim = float2(w, h);
    float2 pos = uv * dim;
    float2 pos1 = floor(pos - 0.5) + 0.5;
    float2 f = pos - pos1;
    float4 rt = bc_weight4(f.x);
    float4 ct = bc_weight4(f.y);
    float4 acc = 0.0;
    [unroll] for (int j = -1; j <= 2; j++) {
        float4 row = 0.0;
        [unroll] for (int k = -1; k <= 2; k++) {
            float2 p = (pos1 + float2(k, j)) / dim;
            row += tex.SampleLevel(samp, p, 0) * rt[k + 1];
        }
        acc += row * ct[j + 1];
    }
    return acc;
}
// lanczos_scale.effect (a = 3, 6x6 taps)
float lz_w(float x) {
    x = abs(x);
    if (x < 0.00001) return 1.0;
    if (x >= 3.0) return 0.0;
    float px = 3.14159265 * x;
    return 3.0 * sin(px) * sin(px / 3.0) / (px * px);
}
float4 sample_lanczos(float2 uv) {
    float w, h;
    tex.GetDimensions(w, h);
    float2 dim = float2(w, h);
    float2 pos = uv * dim;
    float2 pos1 = floor(pos - 0.5) + 0.5;
    float2 f = pos - pos1;
    float4 acc = 0.0;
    float tw = 0.0;
    [unroll] for (int j = -2; j <= 3; j++) {
        float wy = lz_w(f.y - j);
        [unroll] for (int k = -2; k <= 3; k++) {
            float wt = lz_w(f.x - k) * wy;
            acc += tex.SampleLevel(samp, (pos1 + float2(k, j)) / dim, 0) * wt;
            tw += wt;
        }
    }
    return acc / max(tw, 0.00001);
}

// area.effect DrawArea (downscale box filter weighted by coverage)
float4 sample_area(float2 uv, float2 d) {
    float w, h;
    tex.GetDimensions(w, h);
    float2 base = float2(w, h);
    float2 uv_delta = abs(d);
    if (any(uv_delta * base <= 1.0))
        return tex.SampleLevel(samp, uv, 0); // upscaling: bilinear
    float2 uv_min = uv - 0.5 * uv_delta;
    float2 uv_max = uv_min + uv_delta;
    float2 b0 = floor(uv_min * base);
    float2 b1 = ceil(uv_max * base);
    float2 tdim = 1.0 / uv_delta;
    float2 tpos = uv * tdim;
    float2 tmin = tpos - 0.5;
    float2 tmax = tpos + 0.5;
    float2 scale = tdim / base;
    float4 total = 0.0;
    [loop] for (float y = b0.y; y < b1.y && y < b0.y + 64.0; y += 1.0) {
        float hgt = min(y * scale.y + scale.y, tmax.y) - max(y * scale.y, tmin.y);
        [loop] for (float x = b0.x; x < b1.x && x < b0.x + 64.0; x += 1.0) {
            float wid = min(x * scale.x + scale.x, tmax.x) - max(x * scale.x, tmin.x);
            int2 ld = int2(clamp(x, 0.0, w - 1.0), clamp(y, 0.0, h - 1.0));
            total += wid * hgt * tex.Load(int3(ld, 0));
        }
    }
    return total;
}

float4 deint(float2 uv) {
    uint w, h;
    tex.GetDimensions(w, h);
    float th = 1.0 / h;
    float tw = 1.0 / w;
    float row = floor(uv.y * h);
    float field = misc.z;
    int mode = (int)(misc.y + 0.5);
    bool in_field = fmod(row, 2.0) == field;
    float2 here = float2(uv.x, (row + 0.5) * th);
    if (mode == 1 || mode == 2) {
        float r = in_field ? row : row - 1.0 + 2.0 * field;
        return tex.SampleLevel(samp, float2(uv.x, (clamp(r, 0.0, h - 1.0) + 0.5) * th), 0);
    }
    if (mode == 3 || mode == 4) {
        float4 a = tex.SampleLevel(samp, here, 0);
        float4 b = tex.SampleLevel(samp, here + float2(0, in_field ? th : -th), 0);
        return (a + b) * 0.5;
    }
    if (in_field)
        return tex.SampleLevel(samp, here, 0);
    if (mode == 7 || mode == 8)
        return yadif(here, th, tw);
    return (tex.SampleLevel(samp, here - float2(0, th), 0) + tex.SampleLevel(samp, here + float2(0, th), 0)) * 0.5;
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
        float2 p = (uv - uvrect.xy) / size + scroll.xy;
        // scroll_filter without "loop": border addressing (transparent outside)
        if (hdr1.z > 0.5 && (any(p < 0.0) || any(p > 1.0)))
            return float4(0.0, 0.0, 0.0, 0.0);
        uv = uvrect.xy + (hdr1.z > 0.5 ? p : frac(p)) * size;
    }
    if (textured && hdr1.w > 0.0) {
        // bicubic/lanczos_scale.effect AspectUndistortU
        float w = max(uvrect.z - uvrect.x, 0.00001);
        float x = ((uv.x - uvrect.x) / w - 0.5) * 2.0;
        x = (1.0 - hdr1.w) * (x * x * x * x * x) + hdr1.w * x;
        uv.x = uvrect.x + (x * 0.5 + 0.5) * w;
    }
    // derivatives up front (uniform control flow), then one sampling path
    float2 uv_dx = float2(ddx(uv.x), ddy(uv.y));
    float4 c = color;
    if (textured) {
        [branch] if (misc.y > 0.5) c = deint(uv);
        else if (samp4.x > 3.5) c = sample_area(uv, uv_dx);
        else if (samp4.x > 2.5) c = sample_lanczos(uv);
        else if (samp4.x > 1.5) c = sample_bicubic(uv);
        else c = tex.SampleLevel(samp, uv, 0);
    }
    if (textured && misc.x > 1.5)
    {
        // premultiplied layer
        if (c.a > 0.0)
            c.rgb = abs(samp4.z - 2.0) < 0.5 ? linear_to_srgb(srgb_to_linear(c.rgb) / c.a) : c.rgb / c.a;
    }
    else if (textured && misc.x > 0.5)
        c.a = 1.0;
    if (textured && samp4.y > 0.5 && c.a > 0.0 && c.a < 1.0)
        // GS_IMAGE_ALPHA_PREMULTIPLY_SRGB equivalent for straight blending
        c.rgb = linear_to_srgb(srgb_to_linear(c.rgb) * c.a) / c.a;
    if (fx1.w > 0.5)
        c = apply_fx(c, uv, textured);
    if (maskp.z > 0.5)
        c.rgb = lerp(c.rgb, clut_lookup(c.rgb), maskp.w);
    if (maskp.x > 0.5) {
        float2 muv = (i.uv - uvrect.xy) / max(uvrect.zw - uvrect.xy, 0.00001);
        float mk = maskp.y;
        if (mk > 7.5) {
            // lock_aspect (stretch off): mask_filter_render mul_val / add_val
            mk -= 8.0;
            float sw, sh, mw, mh;
            tex.GetDimensions(sw, sh);
            masktex.GetDimensions(mw, mh);
            bool to_x = (sw / sh) < (mw / mh);
            float fix = to_x ? sw / mw : sh / mh;
            float2 ms = float2(mw, mh) * fix;
            float2 src = float2(sw, sh);
            muv = muv * (src / ms) + (-(src * 0.5 - ms * 0.5) / ms);
        }
        float4 m = masktex.Sample(samp, saturate(muv));
        if (mk < 0.5) c.a *= m.a;
        else if (mk < 1.5) { c.rgb *= m.rgb * maskc.rgb; c.a *= maskc.a; }
        else {
            // blend_mul / blend_add / blend_sub_filter.effect: the image
            // (times color) combined with the source, alpha from the image
            float4 r = m * maskc;
            if (mk < 2.5) r.rgb = saturate(r.rgb * c.rgb);
            else if (mk < 3.5) r.rgb = saturate(r.rgb + c.rgb);
            else r.rgb = saturate(r.rgb - c.rgb);
            c = r;
        }
    }
    if (lumap.x > 0.5) {
        float l = lumatex.Sample(samp, i.pos.xy / canvas.xy).r;
        if (lumap.w > 0.5) l = 1.0 - l;
        // stinger track matte: the matte's luma is the alpha
        if (lumap.x > 1.5) { c *= float4(1.0, 1.0, 1.0, l); } else {
        float t = lumap.y, soft = max(lumap.z, 0.0001);
        c.a *= l <= t - soft ? 1.0 : (l >= t ? 0.0 : (t - l) / soft);
        }
    }
    if (samp4.z < 0.5)
        c.a *= canvas.w;
    if (hdr0.x > 0.5) {
        // HDR source: linear scRGB, 1.0 = 80 nits (libobs GS_CS_709_SCRGB)
        float3 l = max(c.rgb, 0.0);
        int tm = (int)(hdr0.y + 0.5);
        if (tm == 2)
            l = maxrgb_eetf(l, hdr0.w, hdr1.x);
        if (tm == 3) {
            // PSMaxrgbSdr: maxRGB to the output peak, which becomes SDR white
            l = maxrgb_eetf(l, hdr0.w, hdr1.x);
            float3 v = pow(saturate(l / hdr1.x), 1.0 / 2.4);
            c.rgb = hdr1.y > 0.5 ? srgb_to_linear(v) * hdr0.z : v;
        } else if (hdr1.y > 0.5) {
            if (tm == 1)
                l = reinhard(l / hdr0.z) * hdr0.z;
            c.rgb = l;
        } else {
            // SDR canvas: tone map by the SDR white level (TonemapReinhard)
            c.rgb = linear_to_srgb(reinhard(l / hdr0.z));
        }
    } else if (misc.w > 0.0) {
        c.rgb = srgb_to_linear(c.rgb) * misc.w;
    }
    if (samp4.z > 0.5) {
        // onto a scene: premultiplied, blended in linear light (the target
        // view encodes) unless the item's blending method is "SRGB off"
        if (samp4.z > 2.5) c.rgb = srgb_to_linear(c.rgb * c.a);
        else if (samp4.z > 1.5) c.rgb = srgb_to_linear(c.rgb) * c.a;
        else c.rgb *= c.a;
        c *= canvas.w;
    }
    return c;
}

VOut vs_full(uint id : SV_VertexID) {
    float2 c = float2(id & 1, id >> 1);
    VOut o;
    o.pos = float4(c.x * 2.0 - 1.0, 1.0 - c.y * 2.0, 0.0, 1.0);
    o.uv = c;
    return o;
}

float4 ps_copy(VOut i) : SV_Target { return float4(to_sdr(tex.Sample(samp, i.uv).rgb), 1.0); }

float ps_y(VOut i) : SV_Target {
    float3 rgb = encode_out(tex.Sample(samp, i.uv).rgb);
    return dot(rgb, row_y.xyz) + row_y.w;
}
float ps_u(VOut i) : SV_Target {
    float3 rgb = encode_out(tex.Sample(samp, i.uv).rgb);
    return dot(rgb, row_u.xyz) + row_u.w;
}
float ps_v(VOut i) : SV_Target {
    float3 rgb = encode_out(tex.Sample(samp, i.uv).rgb);
    return dot(rgb, row_v.xyz) + row_v.w;
}
float2 ps_uv(VOut i) : SV_Target {
    float3 rgb = encode_out(tex.Sample(samp, i.uv).rgb);
    return float2(dot(rgb, row_u.xyz) + row_u.w, dot(rgb, row_v.xyz) + row_v.w);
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
    hdr0: [f32; 4],
    hdr1: [f32; 4],
    samp4: [f32; 4],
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
    /// Transition layer slot (0 = drawn straight onto the canvas).
    pub layer: u8,
    /// Texture holds premultiplied alpha (a rendered scene layer).
    pub premultiplied: bool,
    /// Alpha multiplies the sRGB encoded color (images, video, browsers).
    pub gamma_alpha: bool,
    /// OBS_BLEND_METHOD_SRGB_OFF
    pub srgb_off: bool,
}

/// How a transition layer texture is drawn onto the canvas.
pub struct LayerSpec<'a> {
    pub slot: u8,
    pub transform: Affine2,
    pub opacity: f32,
    pub luma: Option<(&'a ID3D11Texture2D, f32, f32, bool)>,
}

struct Target {
    tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    /// encodes linear light to sRGB (SDR scenes)
    srgb: Option<ID3D11RenderTargetView>,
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
            srgb: None,
            tex,
            w,
            h,
        })
    }

    /// Target for a scene: half floats for HDR, else sRGB blended in linear light.
    fn scene(dev: &Device, w: u32, h: u32, hdr: bool) -> Result<Self> {
        if hdr {
            return Self::new(dev, w, h, DXGI_FORMAT_R16G16B16A16_FLOAT);
        }
        let bind = D3D11_BIND_FLAG(D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0);
        let tex = dev.texture(w, h, DXGI_FORMAT_B8G8R8A8_TYPELESS, bind)?;
        let rtv = |f: DXGI_FORMAT| -> Result<ID3D11RenderTargetView> {
            let d = D3D11_RENDER_TARGET_VIEW_DESC { Format: f, ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
            let mut v = None;
            unsafe { dev.device.CreateRenderTargetView(&tex, Some(&d), Some(&mut v))? };
            Ok(v.unwrap())
        };
        let mut d = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            ViewDimension: windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        d.Anonymous.Texture2D = D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 };
        let mut srv = None;
        unsafe { dev.device.CreateShaderResourceView(&tex, Some(&d), Some(&mut srv))? };
        let (plain, srgb) = (rtv(DXGI_FORMAT_B8G8R8A8_UNORM)?, rtv(DXGI_FORMAT_B8G8R8A8_UNORM_SRGB)?);
        Ok(Self { srv: srv.unwrap(), rtv: plain, srgb: Some(srgb), tex, w, h })
    }
}

struct Readback {
    planes: Vec<[ID3D11Texture2D; 2]>,
    cur: usize,
    primed: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ConvCb {
    rows: [[f32; 4]; 3],
    p: [f32; 4],
}

fn plane_format(p: &Plane) -> DXGI_FORMAT {
    match (p.kind, p.wide) {
        (PlaneKind::Rgb, _) => DXGI_FORMAT_B8G8R8A8_UNORM,
        (PlaneKind::Uv, false) => DXGI_FORMAT_R8G8_UNORM,
        (PlaneKind::Uv, true) => DXGI_FORMAT_R16G16_UNORM,
        (_, false) => DXGI_FORMAT_R8_UNORM,
        (_, true) => DXGI_FORMAT_R16_UNORM,
    }
}

fn plane_row_bytes(p: &Plane) -> usize {
    let comps = match p.kind {
        PlaneKind::Rgb => 4,
        PlaneKind::Uv => 2,
        _ => 1,
    };
    p.width as usize
        * comps
        * if p.wide && p.kind != PlaneKind::Rgb {
            2
        } else {
            1
        }
}

pub struct Compositor {
    dev: Device,
    vs_item: ID3D11VertexShader,
    ps_item: ID3D11PixelShader,
    vs_full: ID3D11VertexShader,
    ps_copy: ID3D11PixelShader,
    ps_y: ID3D11PixelShader,
    ps_u: ID3D11PixelShader,
    ps_v: ID3D11PixelShader,
    ps_uv: ID3D11PixelShader,
    conv_cb: ID3D11Buffer,
    pub color: VideoColor,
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
    /// views of the scene being drawn: (plain, sRGB encoding)
    scene_rt: Option<(ID3D11RenderTargetView, Option<ID3D11RenderTargetView>)>,
    out_planes: Vec<(Plane, Target)>,
    /// yadif: previous frame per source (copied before each update)
    prev_frames: HashMap<String, (ID3D11Texture2D, ID3D11ShaderResourceView)>,
    /// sources drawn with yadif in the last frame
    yadif_keys: std::collections::HashSet<String>,
    readback: Option<Readback>,
    preview_rt: Option<Target>,
    preview_stage: Option<ID3D11Texture2D>,
    /// Multiview thumbnails use their own (small) target so the preview
    /// target is not re-created every frame.
    thumb_rt: Option<Target>,
    thumb_stage: Option<ID3D11Texture2D>,
    /// filter pass targets by (source, pass index); dropped when unused
    pass_rts: HashMap<(String, usize), (Target, bool)>,
    /// transition layers (one texture per scene being transitioned)
    layer_rts: Vec<Option<Target>>,
}

impl Compositor {
    pub fn new(dev: &Device, canvas: (u32, u32), output: (u32, u32)) -> Result<Self> {
        Self::with_color(dev, canvas, output, VideoColor::default())
    }

    /// `color`: output format / color space / range (obs_video_info
    /// output_format, colorspace, range) and the HDR levels.
    pub fn with_color(
        dev: &Device,
        canvas: (u32, u32),
        output: (u32, u32),
        color: VideoColor,
    ) -> Result<Self> {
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
        let mut conv_cb = None;
        let conv = ConvCb {
            rows: color.yuv_rows(),
            p: [
                match color.space {
                    ColorSpace::Pq => 1.0,
                    ColorSpace::Hlg => 2.0,
                    _ => 0.0,
                },
                color.sdr_white / 80.0,
                color.hdr_peak,
                0.0,
            ],
        };
        unsafe {
            d.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: std::mem::size_of::<ConvCb>() as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                Some(&D3D11_SUBRESOURCE_DATA {
                    pSysMem: &conv as *const _ as _,
                    ..Default::default()
                }),
                Some(&mut conv_cb),
            )?
        };
        let mut out_planes = Vec::new();
        for p in color.format.gpu_planes(output.0, output.1) {
            out_planes.push((p, Target::new(dev, p.width, p.height, plane_format(&p))?));
        }
        Ok(Self {
            vs_item: mk_vs("vs_item")?,
            ps_item: mk_ps("ps_item")?,
            vs_full: mk_vs("vs_full")?,
            ps_copy: mk_ps("ps_copy")?,
            ps_y: mk_ps("ps_y")?,
            ps_u: mk_ps("ps_u")?,
            ps_v: mk_ps("ps_v")?,
            ps_uv: mk_ps("ps_uv")?,
            conv_cb: conv_cb.unwrap(),
            color,
            cb: cb.unwrap(),
            linear: sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR)?,
            point: sampler(D3D11_FILTER_MIN_MAG_MIP_POINT)?,
            blends: HashMap::new(),
            no_blend,
            raster: raster.unwrap(),
            srv_cache: HashMap::new(),
            canvas,
            output,
            canvas_rt: Target::scene(dev, canvas.0, canvas.1, color.hdr())?,
            scene_rt: None,
            layer_rts: Vec::new(),
            out_planes,
            prev_frames: HashMap::new(),
            yadif_keys: Default::default(),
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
        self.render_scene_layers(items, &[])
    }

    /// Transitions (obs-transition.c): each scene is rendered into its own
    /// texture (layer slot), then the textures are combined on the canvas.
    /// Items with `layer` 0 are drawn on top afterwards.
    pub fn render_scene_layers(&mut self, items: &[DrawItem], layers: &[LayerSpec]) -> Result<()> {
        for v in self.pass_rts.values_mut() {
            v.1 = false;
        }
        let ctx = self.dev.context.clone();
        let mut layer_tex = Vec::new();
        for spec in layers {
            let slot = spec.slot as usize;
            if self.layer_rts.len() <= slot {
                self.layer_rts.resize_with(slot + 1, || None);
            }
            if self.layer_rts[slot].is_none() {
                self.layer_rts[slot] =
                    Some(Target::scene(&self.dev, self.canvas.0, self.canvas.1, self.color.hdr())?);
            }
            let t = self.layer_rts[slot].as_ref().unwrap();
            let (rtv, srv) = (t.rtv.clone(), t.srv.clone());
            self.scene_rt = Some((t.rtv.clone(), t.srgb.clone()));
            unsafe { ctx.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 0.0]) };
            self.draw_list(&rtv, items.iter().filter(|i| i.layer == spec.slot))?;
            let tex = self.layer_rts[slot].as_ref().unwrap().tex.clone();
            {
                // the texture is typeless: draw_item must use this view
                use windows::core::Interface;
                self.srv_cache.insert(tex.as_raw() as usize, (tex.clone(), srv));
            }
            layer_tex.push(tex);
        }
        if layers.is_empty() {
            self.layer_rts.clear(); // MEMORY: only kept while transitioning
        }
        let rtv = self.canvas_rt.rtv.clone();
        self.scene_rt = Some((rtv.clone(), self.canvas_rt.srgb.clone()));
        unsafe { ctx.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 1.0]) };
        self.begin_items(&rtv, self.canvas);
        for (spec, tex) in layers.iter().zip(&layer_tex) {
            let item = DrawItem {
                source: DrawSource::Texture {
                    texture: tex,
                    width: self.canvas.0,
                    height: self.canvas.1,
                },
                transform: spec.transform,
                crop: Crop::default(),
                filter: ScaleFilter::Bilinear,
                blend: BlendType::Normal,
                opacity: spec.opacity,
                deinterlace: None,
                passes: Vec::new(),
                key: "",
                effect: None,
                time: 0.0,
                luma: spec.luma,
                mask: None,
                clut: None,
                layer: 0,
                premultiplied: true,
                gamma_alpha: false,
                srgb_off: false,
            };
            self.draw_item(&item, self.canvas, None)?;
        }
        self.draw_list(&rtv, items.iter().filter(|i| i.layer == 0))?;
        unsafe { ctx.PSSetShaderResources(0, Some(&[None, None, None, None, None])) };
        self.pass_rts.retain(|_, v| v.1); // MEMORY: free textures of removed sources
        Ok(())
    }

    fn draw_list<'b, 'a: 'b>(
        &mut self,
        rtv: &ID3D11RenderTargetView,
        items: impl Iterator<Item = &'b DrawItem<'a>>,
    ) -> Result<()> {
        self.begin_items(rtv, self.canvas);
        for it in items {
            if !it.passes.is_empty() {
                if let DrawSource::Texture {
                    texture,
                    width,
                    height,
                } = &it.source
                {
                    let out = self.run_passes(it, texture, *width, *height)?;
                    self.begin_items(rtv, self.canvas);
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
                layer: 0,
                premultiplied: false,
                gamma_alpha: false,
                srgb_off: false,
            };
            let nb = self.no_blend.clone();
            self.draw_item(&item, (w, h), Some(nb))?;
            unsafe {
                self.dev
                    .context
                    .PSSetShaderResources(0, Some(&[None, None, None, None, None]))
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
        let hdr_src = matches!(&it.source, DrawSource::Texture { texture, .. }
            if crate::d3d::texture_size(texture).2 == DXGI_FORMAT_R16G16B16A16_FLOAT);
        if hdr_src && blend_override.is_none() {
            let tm = it.effect.and_then(|e| e.tonemap);
            cbd.hdr0 = [
                1.0,
                tm.map(|t| t.0 as f32 + 1.0).unwrap_or(0.0),
                tm.map(|t| t.1).unwrap_or(self.color.sdr_white) / 80.0,
                tm.map(|t| t.2).unwrap_or(10000.0) / 80.0,
            ];
            cbd.hdr1 = [
                tm.map(|t| t.3).unwrap_or(self.color.hdr_peak) / 80.0,
                self.color.hdr() as i32 as f32,
                0.0,
                0.0,
            ];
        } else if blend_override.is_none() && self.color.hdr() {
            // SDR sources on the HDR canvas: sRGB -> linear, SDR white level
            cbd.misc[3] = self.color.sdr_white / 80.0;
        }
        let mut prev_srv = None;
        if let Some((m, _)) = it.deinterlace {
            if m == 7 || m == 8 {
                self.yadif_keys.insert(it.key.to_string());
                prev_srv = self.prev_frames.get(it.key).map(|(_, v)| v.clone());
            }
        }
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
            // scroll_filter_tick: wraps with "loop", else stops at 1
            let lp = e.scroll_loop;
            let off = |speed: f32| {
                let v = speed as f64 * it.time;
                (if lp { v.rem_euclid(1.0) } else { v.min(1.0) }) as f32
            };
            cbd.scroll = [off(e.scroll[0]), off(e.scroll[1]), 1.0 / tw, 1.0 / th];
            cbd.hdr1[2] = (!lp) as i32 as f32;
            cbd.hdr1[3] = e.undistort;
            cbd.samp4[1] = e.linear_alpha as i32 as f32;
        }
        if it.premultiplied {
            cbd.misc[0] = 2.0;
            cbd.misc[3] = 0.0;
            cbd.hdr0[0] = 0.0;
        }
        let luma_srv = match it.luma {
            Some((lt, time, soft, inv)) => {
                // softness < 0 marks a track matte
                let mode = if soft < 0.0 { 2.0 } else { 1.0 };
                cbd.lumap = [mode, time, soft.max(0.0), inv as i32 as f32];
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
        if blend_override.is_none() {
            let (plain, srgb) = self.scene_rt.clone().expect("render_scene_layers sets it");
            let linear = srgb.filter(|_| !it.srgb_off);
            cbd.samp4[2] = match (&linear, it.gamma_alpha) {
                (None, _) => 1.0,
                (_, false) => 2.0,
                (_, true) => 3.0,
            };
            let rtv = linear.unwrap_or(plain);
            unsafe { ctx.OMSetRenderTargets(Some(&[Some(rtv)]), None) };
        }
        let blend = match blend_override {
            Some(b) => b,
            None => self.blend_state(it.blend)?,
        };
        let samp = if it.filter == ScaleFilter::Point {
            &self.point
        } else {
            &self.linear
        };
        cbd.samp4[0] = match it.filter {
            ScaleFilter::Bicubic => 2.0,
            ScaleFilter::Lanczos => 3.0,
            ScaleFilter::Area => 4.0,
            _ => 0.0,
        };
        unsafe {
            ctx.UpdateSubresource(&self.cb, 0, None, &cbd as *const _ as _, 0, 0);
            let prev = prev_srv.clone().or_else(|| srv.clone());
            ctx.PSSetShaderResources(0, Some(&[srv, luma_srv, mask_srv, clut_srv, prev]));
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
            ctx.PSSetConstantBuffers(1, Some(&[Some(self.conv_cb.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.linear.clone())]));
            ctx.OMSetBlendState(&self.no_blend, None, 0xffff_ffff);
            ctx.Draw(4, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
        }
    }

    /// render_convert_texture: scale canvas to output size and convert to
    /// the output format's planes.
    pub fn convert_output(&mut self) {
        let src = self.canvas_rt.srv.clone();
        let planes: Vec<(Plane, ID3D11RenderTargetView, u32, u32)> = self
            .out_planes
            .iter()
            .map(|(p, t)| (*p, t.rtv.clone(), t.w, t.h))
            .collect();
        for (p, rtv, w, h) in planes {
            let ps = match p.kind {
                PlaneKind::Y => self.ps_y.clone(),
                PlaneKind::U => self.ps_u.clone(),
                PlaneKind::V => self.ps_v.clone(),
                PlaneKind::Uv => self.ps_uv.clone(),
                PlaneKind::Rgb => self.ps_copy.clone(),
            };
            self.full_pass(&ps, &src, &rtv, w, h);
        }
    }

    /// Called before an async source's texture receives a new frame: keeps
    /// the outgoing frame for yadif's temporal check.
    pub fn before_frame_update(&mut self, key: &str, tex: &ID3D11Texture2D) {
        if !self.yadif_keys.contains(key) {
            self.prev_frames.remove(key);
            return;
        }
        let mut d = D3D11_TEXTURE2D_DESC::default();
        unsafe { tex.GetDesc(&mut d) };
        let ok = self.prev_frames.get(key).map(|(p, _)| {
            let mut pd = D3D11_TEXTURE2D_DESC::default();
            unsafe { p.GetDesc(&mut pd) };
            (pd.Width, pd.Height, pd.Format) == (d.Width, d.Height, d.Format)
        });
        if ok != Some(true) {
            let Ok(t) = self
                .dev
                .texture(d.Width, d.Height, d.Format, D3D11_BIND_SHADER_RESOURCE)
            else {
                return;
            };
            let Ok(v) = self.dev.srv(&t) else { return };
            self.prev_frames.insert(key.to_string(), (t, v));
        }
        if let Some((p, _)) = self.prev_frames.get(key) {
            unsafe { self.dev.context.CopyResource(p, tex) };
        }
    }

    /// render_convert_texture into an encoder texture (NV12 / P010 plane
    /// views): Y and interleaved UV, for texture-based encoders.
    pub fn convert_into(
        &mut self,
        y: &ID3D11RenderTargetView,
        uv: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
    ) {
        let src = self.canvas_rt.srv.clone();
        self.full_pass(&self.ps_y.clone(), &src, y, w, h);
        self.full_pass(&self.ps_uv.clone(), &src, uv, w.div_ceil(2), h.div_ceil(2));
    }

    /// Output planes as GPU textures (for texture-based encoders).
    pub fn output_textures(&self) -> Vec<&ID3D11Texture2D> {
        self.out_planes.iter().map(|(_, t)| &t.tex).collect()
    }

    /// stage_output_texture + download_frame: copy this frame to a staging
    /// surface and read back the *previous* one (avoids a GPU stall).
    /// `write` receives the planes tightly packed.
    pub fn download(&mut self, active: bool, write: impl FnOnce(&[Vec<u8>])) -> Result<()> {
        if !active {
            self.readback = None; // MEMORY: free staging surfaces when unused
            return Ok(());
        }
        if self.readback.is_none() {
            let mut planes = Vec::new();
            for (p, _) in &self.out_planes {
                let f = plane_format(p);
                planes.push([
                    self.dev.staging(p.width, p.height, f)?,
                    self.dev.staging(p.width, p.height, f)?,
                ]);
            }
            self.readback = Some(Readback {
                planes,
                cur: 0,
                primed: false,
            });
        }
        let ctx = self.dev.context.clone();
        let rb = self.readback.as_mut().unwrap();
        let cur = rb.cur;
        for (st, (_, t)) in rb.planes.iter().zip(&self.out_planes) {
            unsafe { ctx.CopyResource(&st[cur], &t.tex) };
        }
        let prev = 1 - cur;
        rb.cur = prev;
        if !rb.primed {
            rb.primed = true;
            return Ok(());
        }
        let mut data = Vec::with_capacity(rb.planes.len());
        for (st, (p, _)) in rb.planes.iter().zip(&self.out_planes) {
            data.push(map_plane(
                &ctx,
                &st[prev],
                plane_row_bytes(p),
                p.height as usize,
            )?);
        }
        write(&data);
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

/// obs_blend_mode_params (the shader's output is premultiplied).
fn make_blend(d: &ID3D11Device, b: Option<BlendType>) -> Result<ID3D11BlendState> {
    use windows::Win32::Graphics::Direct3D11 as x;
    let (one, inv) = (x::D3D11_BLEND_ONE, x::D3D11_BLEND_INV_SRC_ALPHA);
    let add = x::D3D11_BLEND_OP_ADD;
    // (source, source alpha, destination, destination alpha, operation)
    let p = match b.unwrap_or(BlendType::Normal) {
        BlendType::Normal => (one, one, inv, inv, add),
        BlendType::Additive => (one, one, one, one, add),
        BlendType::Subtract => (one, one, one, one, x::D3D11_BLEND_OP_REV_SUBTRACT),
        BlendType::Screen => (one, one, x::D3D11_BLEND_INV_SRC_COLOR, inv, add),
        BlendType::Multiply => (x::D3D11_BLEND_DEST_COLOR, x::D3D11_BLEND_DEST_ALPHA, inv, inv, add),
        BlendType::Lighten => (one, one, one, one, x::D3D11_BLEND_OP_MAX),
        BlendType::Darken => (one, one, one, one, x::D3D11_BLEND_OP_MIN),
    };
    let rt = D3D11_RENDER_TARGET_BLEND_DESC {
        BlendEnable: b.is_some().into(),
        SrcBlend: p.0,
        DestBlend: p.2,
        BlendOp: p.4,
        SrcBlendAlpha: p.1,
        DestBlendAlpha: p.3,
        BlendOpAlpha: p.4,
        RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
    };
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
    /// Transition layers: each scene into its own texture, crossfaded;
    /// a half-transparent item keeps its colour through the layer.
    #[test]
    fn transition_layers_crossfade() {
        let Ok(dev) = Device::new() else {
            return;
        };
        let mut comp = Compositor::new(&dev, (64, 32), (64, 32)).expect("shaders compile");
        let mk = |rgba: [f32; 4], layer: u8| DrawItem {
            source: DrawSource::Color {
                rgba,
                width: 64,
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
            layer,
            premultiplied: false,
            gamma_alpha: false,
            srgb_off: false,
        };
        let items = [mk([1.0, 0.0, 0.0, 1.0], 1), mk([0.0, 0.0, 1.0, 0.5], 2)];
        let spec = |slot, opacity| LayerSpec {
            slot,
            transform: Affine2::IDENTITY,
            opacity,
            luma: None,
        };
        // "from" fully shown under a half-transparent blue "to" layer
        comp.render_scene_layers(&items, &[spec(1, 1.0), spec(2, 1.0)])
            .unwrap();
        let (_, _, px) = comp.preview(64).unwrap();
        assert!(
            (px[0] as i32 - 188).abs() <= 6 && (px[2] as i32 - 188).abs() <= 6,
            "{:?}",
            &px[..4]
        );
        // only the blue layer at full opacity over black: blue at half
        comp.render_scene_layers(&items, &[spec(2, 1.0)]).unwrap();
        let (_, _, px) = comp.preview(64).unwrap();
        assert!(
            px[0] < 6 && (px[2] as i32 - 188).abs() <= 6,
            "{:?}",
            &px[..4]
        );
        // fade: red layer at 50% over black
        comp.render_scene_layers(&items, &[spec(1, 0.5)]).unwrap();
        let (_, _, px) = comp.preview(64).unwrap();
        assert!(
            (px[0] as i32 - 188).abs() <= 6 && px[2] < 6,
            "{:?}",
            &px[..4]
        );
    }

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
            layer: 0,
            premultiplied: false,
            gamma_alpha: false,
            srgb_off: false,
        };
        let mut got = None;
        for _ in 0..2 {
            comp.render_scene(std::slice::from_ref(&item)).unwrap();
            comp.convert_output();
            comp.download(true, |p| got = Some((p[0].clone(), p[1].clone())))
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

    /// HDR source (FP16 scRGB, 4.0 = 320 nits) on an SDR canvas is tone
    /// mapped by the SDR white level (300): reinhard(1.0667) -> sRGB ~190.
    #[test]
    fn hdr_source_tonemapped_on_sdr_canvas() {
        let Ok(dev) = Device::new() else {
            assert!(std::env::var_os("OBSR_REQUIRE_D3D").is_none());
            return;
        };
        let mut comp = Compositor::new(&dev, (16, 16), (16, 16)).unwrap();
        let tex = dev
            .texture(
                16,
                16,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                D3D11_BIND_SHADER_RESOURCE,
            )
            .unwrap();
        let px: Vec<u16> = (0..16 * 16)
            .flat_map(|_| [0x4400u16, 0x4400, 0x4400, 0x3c00])
            .collect();
        unsafe {
            dev.context
                .UpdateSubresource(&tex, 0, None, px.as_ptr() as _, 16 * 8, 0)
        };
        let item = DrawItem {
            source: DrawSource::Texture {
                texture: &tex,
                width: 16,
                height: 16,
            },
            deinterlace: None,
            passes: Vec::new(),
            key: "hdr",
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
            layer: 0,
            premultiplied: false,
            gamma_alpha: false,
            srgb_off: false,
        };
        comp.render_scene(std::slice::from_ref(&item)).unwrap();
        let (_, _, rgba) = comp.preview(16).unwrap();
        assert!((rgba[0] as i32 - 190).abs() <= 6, "got {}", rgba[0]);
    }

    /// HDR: SDR white on a Rec. 2100 PQ canvas, P010 output. 300 nit SDR
    /// white -> PQ 0.6214 -> 10-bit Y 608 (MSB aligned), neutral chroma.
    #[test]
    fn hdr_pq_p010_output() {
        let Ok(dev) = Device::new() else {
            assert!(std::env::var_os("OBSR_REQUIRE_D3D").is_none());
            return;
        };
        let color = VideoColor {
            format: obsr_core::VideoFormat::P010,
            space: ColorSpace::Pq,
            ..Default::default()
        };
        let mut comp = Compositor::with_color(&dev, (16, 16), (16, 16), color).unwrap();
        let item = DrawItem {
            source: DrawSource::Color {
                rgba: [1.0, 1.0, 1.0, 1.0],
                width: 16,
                height: 16,
            },
            deinterlace: None,
            passes: Vec::new(),
            key: "w",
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
            layer: 0,
            premultiplied: false,
            gamma_alpha: false,
            srgb_off: false,
        };
        let mut got = None;
        for _ in 0..2 {
            comp.render_scene(std::slice::from_ref(&item)).unwrap();
            comp.convert_output();
            comp.download(true, |p| got = Some(p.to_vec())).unwrap();
        }
        let p = got.expect("frame");
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].len(), 16 * 16 * 2);
        assert_eq!(p[1].len(), 8 * 8 * 4);
        let y = u16::from_le_bytes([p[0][0], p[0][1]]) >> 6;
        let u = u16::from_le_bytes([p[1][0], p[1][1]]) >> 6;
        let v = u16::from_le_bytes([p[1][2], p[1][3]]) >> 6;
        assert!((y as i32 - 608).abs() <= 3, "Y {y}");
        assert!(
            (u as i32 - 512).abs() <= 2 && (v as i32 - 512).abs() <= 2,
            "uv {u} {v}"
        );
        // the SDR preview of the HDR canvas is white again
        let (_, _, rgba) = comp.preview(16).unwrap();
        assert!(rgba[0] > 250, "preview {:?}", &rgba[..4]);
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
            layer: 0,
            premultiplied: false,
            gamma_alpha: false,
            srgb_off: false,
        };
        comp.render_scene(std::slice::from_ref(&item)).unwrap();
        let (_, _, rgba) = comp.preview(16).unwrap();
        // white at 25% alpha over black, in linear light
        assert!((rgba[0] as i32 - 137).abs() <= 4, "got {:?}", &rgba[..4]);
    }

    /// Blending method: linear light by default, encoded values with SRGB
    /// off; images apply their alpha to the encoded color (obs-scene.c,
    /// GS_IMAGE_ALPHA_PREMULTIPLY).
    #[test]
    fn blending_methods() {
        let Ok(dev) = Device::new() else {
            assert!(std::env::var_os("OBSR_REQUIRE_D3D").is_none());
            return;
        };
        let mut comp = Compositor::new(&dev, (16, 16), (16, 16)).unwrap();
        let mut got = |gamma_alpha: bool, srgb_off: bool, blend: BlendType| {
            let item = |rgba: [f32; 4]| DrawItem {
                source: DrawSource::Color { rgba, width: 16, height: 16 },
                deinterlace: None,
                passes: Vec::new(),
                key: "c",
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
                layer: 0,
                premultiplied: false,
                gamma_alpha,
                srgb_off,
            };
            let top = DrawItem { blend, ..item([1.0, 1.0, 1.0, 0.5]) };
            comp.render_scene(&[item([0.5, 0.0, 0.0, 1.0]), top]).unwrap();
            let (_, _, p) = comp.preview(16).unwrap();
            [p[0] as i32, p[1] as i32]
        };
        let near = |a: [i32; 2], b: [i32; 2]| assert!((a[0] - b[0]).abs() <= 3 && (a[1] - b[1]).abs() <= 3, "{a:?} {b:?}");
        near(got(false, false, BlendType::Normal), [204, 188]);
        near(got(true, false, BlendType::Normal), [154, 128]);
        near(got(false, true, BlendType::Normal), [191, 128]);
        near(got(false, true, BlendType::Additive), [255, 128]);
        near(got(false, true, BlendType::Lighten), [128, 128]);
    }
}
