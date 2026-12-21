// Gameplay renderer: skin sprites (optionally tinted) and slider bodies with a depth buffer, premultiplied output.
struct Globals {
    viewport: vec2<f32>,
    sheet: vec2<f32>,
    scale: vec4<f32>,  // scale, origin.x, origin.y, bg_brightness (1 - dim)
    vp: vec4<f32>,     // gameplay viewport rect in pixels: x, y, w, h
};
@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var sheet_tex: texture_2d<f32>;
@group(0) @binding(2) var sheet_smp: sampler;

struct Inst {
    @location(0) pos: vec2<f32>,
    @location(1) half_size: vec2<f32>,
    @location(2) rot_alpha: vec2<f32>,
    @location(3) uv: vec4<f32>,
    @location(4) color: vec4<f32>,
    @location(5) params: vec4<f32>,
};
struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) color: vec4<f32>,
    @location(3) tint: f32,
};

@vertex
fn vs_sprite(@builtin(vertex_index) vi: u32, inst: Inst) -> VOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0),
        vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0));
    let c = corners[vi];
    let local = c * inst.half_size;
    let cs = cos(inst.rot_alpha.x);
    let sn = sin(inst.rot_alpha.x);
    let p = inst.pos + vec2<f32>(local.x * cs - local.y * sn, local.x * sn + local.y * cs);
    var o: VOut;
    o.clip = vec4<f32>(p.x / g.viewport.x * 2.0 - 1.0, 1.0 - p.y / g.viewport.y * 2.0, 0.5, 1.0);
    o.uv = mix(inst.uv.xy, inst.uv.zw, c * 0.5 + 0.5);
    o.alpha = inst.rot_alpha.y;
    o.color = inst.color;
    o.tint = inst.params.x;
    return o;
}

@fragment
fn fs_sprite(v: VOut) -> @location(0) vec4<f32> {
    var t = textureSample(sheet_tex, sheet_smp, v.uv / g.sheet);
    if v.tint > 0.5 {
        t = vec4<f32>(t.rgb * v.color.rgb, t.a);
    }
    return t * v.alpha;
}

// Map background quad: aspect-fill cover inside `g.vp`, dimmed by `g.scale.w`.
struct BgOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_bg(@builtin(vertex_index) vi: u32) -> BgOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0));
    let c = corners[vi];
    let p = g.vp.xy + c * g.vp.zw;
    var o: BgOut;
    o.clip = vec4<f32>(p.x / g.viewport.x * 2.0 - 1.0, 1.0 - p.y / g.viewport.y * 2.0, 0.999, 1.0);
    o.uv = c;
    return o;
}

fn bg_hash(p: vec2<u32>, seed: u32) -> f32 {
    var x = p.x * 1973u + p.y * 9277u + seed * 26699u;
    x = (x ^ (x >> 15u)) * 0x2c1b3c6du;
    x = (x ^ (x >> 12u)) * 0x297a2d39u;
    x = x ^ (x >> 15u);
    return f32(x >> 8u) / 16777216.0;
}

@fragment
fn fs_bg(v: BgOut) -> @location(0) vec4<f32> {
    let td = vec2<f32>(textureDimensions(sheet_tex));
    let va = g.vp.z / max(g.vp.w, 1.0);
    let ta = td.x / max(td.y, 1.0);
    var uv = v.uv;
    if va > ta {
        let k = ta / va;
        uv.y = (uv.y - 0.5) * k + 0.5;
    } else {
        let k = va / ta;
        uv.x = (uv.x - 0.5) * k + 0.5;
    }
    let t = textureSample(sheet_tex, sheet_smp, uv);
    // 16-bit float blurred background -> dimmed -> 1-LSB triangular noise (exact same dither as blur.rs)
    let p = vec2<u32>(v.clip.xy);
    let dither = (bg_hash(p, 1u) + bg_hash(p, 2u) - 1.0) / 255.0;
    let rgb = clamp(t.rgb * g.scale.w + vec3<f32>(dither), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(rgb, 1.0);
}

// Fullscreen triangle + separable 16-bit float Gaussian blur pass for the map background.
@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> BgOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: BgOut;
    o.clip = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(p.x, 1.0 - p.y);
    return o;
}

@fragment
fn fs_ui_blit(v: BgOut) -> @location(0) vec4<f32> {
    return textureSampleLevel(sheet_tex, sheet_smp, v.uv, 0.0);
}

@fragment
fn fs_bg_blur(v: BgOut) -> @location(0) vec4<f32> {
    // g.vp.xy = UV step per texel along pass axis; g.vp.z = Gaussian sigma in texels
    let sigma = max(g.vp.z, 0.25);
    let inv2s2 = -0.5 / (sigma * sigma);
    let rad = min(i32(ceil(sigma * 3.0)), 64);
    var sum = textureSampleLevel(sheet_tex, sheet_smp, v.uv, 0.0).rgb;
    var wsum = 1.0;
    var i = 1;
    loop {
        if i > rad {
            break;
        }
        let w1 = exp(f32(i * i) * inv2s2);
        if i + 1 <= rad {
            let w2 = exp(f32((i + 1) * (i + 1)) * inv2s2);
            let w = w1 + w2;
            let off = (f32(i) * w1 + f32(i + 1) * w2) / max(w, 1e-6);
            let d = g.vp.xy * off;
            let uv_p = clamp(v.uv + d, vec2<f32>(0.0), vec2<f32>(1.0));
            let uv_m = clamp(v.uv - d, vec2<f32>(0.0), vec2<f32>(1.0));
            sum += (textureSampleLevel(sheet_tex, sheet_smp, uv_p, 0.0).rgb + textureSampleLevel(sheet_tex, sheet_smp, uv_m, 0.0).rgb) * w;
            wsum += 2.0 * w;
            i += 2;
        } else {
            let d = g.vp.xy * f32(i);
            let uv_p = clamp(v.uv + d, vec2<f32>(0.0), vec2<f32>(1.0));
            let uv_m = clamp(v.uv - d, vec2<f32>(0.0), vec2<f32>(1.0));
            sum += (textureSampleLevel(sheet_tex, sheet_smp, uv_p, 0.0).rgb + textureSampleLevel(sheet_tex, sheet_smp, uv_m, 0.0).rgb) * w1;
            wsum += 2.0 * w1;
            i += 1;
        }
    }
    return vec4<f32>(sum / wsum, 1.0);
}
struct SIn {
    @location(0) p: vec4<f32>,            // x, y (view units), offset from the path over the radius (length 0 on the path, 1 at the border)
    @location(1) border: vec4<f32>,
    @location(2) outer: vec4<f32>,
    @location(3) inner: vec4<f32>,
    @location(4) misc: vec4<f32>,         // alpha, body alpha, depth slot, depth range
};
struct SOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) off: vec2<f32>,
    @location(1) border: vec4<f32>,
    @location(2) outer: vec4<f32>,
    @location(3) inner: vec3<f32>,
    @location(4) misc: vec4<f32>,
};
struct SFrag {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
};

@vertex
fn vs_slider(i: SIn) -> SOut {
    let p = i.p.xy * g.scale.x + g.scale.yz;
    var o: SOut;
    // depth: each slider owns a slot, and inside it the path centre is nearest
    // the depth is written per pixel from the exact distance (see slider_depth)
    o.clip = vec4<f32>(p.x / g.viewport.x * 2.0 - 1.0, 1.0 - p.y / g.viewport.y * 2.0, i.misc.z, 1.0);
    o.off = i.p.zw;
    o.border = i.border;
    o.outer = i.outer;
    o.inner = i.inner.rgb;
    o.misc = i.misc;
    return o;
}

// each slider owns a depth slot, and inside it the path centre is nearest
fn slider_depth(v: SOut) -> f32 {
    return v.misc.z + length(v.off) * v.misc.w;
}

// the pre-pass and the colour pass share this entry point, so both write the very same depth
@fragment
fn fs_slider(v: SOut) -> SFrag {
    return SFrag(slider_color(v), slider_depth(v));
}

fn slider_color(v: SOut) -> vec4<f32> {
    let pos = 1.0 - length(v.off);
    let border_portion = v.border.w;
    let shadow_portion = v.outer.w;
    // one pixel of anti-aliasing on every inner edge (the outer silhouette is handled by multisampling)
    let w = max(fwidth(pos), 1e-4);
    var shadow_a = 0.0;
    if shadow_portion > 0.0 {
        shadow_a = 0.25 * clamp(pos / shadow_portion, 0.0, 1.0);
    }
    let in_border = smoothstep(shadow_portion - w, shadow_portion + w, pos) * (1.0 - smoothstep(border_portion - w, border_portion + w, pos));
    let in_body = smoothstep(border_portion - w, border_portion + w, pos);
    let u = clamp((pos - border_portion) / max(1.0 - border_portion, 1e-4), 0.0, 1.0);
    let body_rgb = mix(v.outer.rgb, v.inner, u);
    // premultiplied layers: shadow, then border, then body
    let a = shadow_a * (1.0 - in_border) * (1.0 - in_body);
    let ba = in_border;
    let ya = in_body * v.misc.y;
    let pm = v.border.rgb * ba + body_rgb * ya;
    let pa = ba + ya + a;
    return vec4<f32>(pm, min(pa, 1.0)) * v.misc.x;
}
