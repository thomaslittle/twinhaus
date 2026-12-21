// Twinhaus post-processing: physically based bloom (dual-filter down/up
// chain with a soft threshold), depth of field, AgX tone mapping, then FXAA
// onto the swap chain. The resolved scene arrives compressed (see
// resolve_safe in gpu_shader.wgsl); `expand` undoes that. fs_down also builds
// the blur pyramid the resolve pass reads for glossy reflections.

struct Post {
    texel: vec4<f32>,          // 1/src_w, 1/src_h, src_w, src_h
    params: vec4<f32>,         // threshold, knee, bloom strength, first pass (1/0)
    extra: vec4<f32>,          // time, vignette, grain, -
};

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> u: Post;
@group(0) @binding(3) var aux: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> VsOut {
    var p = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var out: VsOut;
    out.pos = vec4<f32>(p[i], 0.0, 1.0);
    out.uv = vec2<f32>(p[i].x * 0.5 + 0.5, 0.5 - p[i].y * 0.5);
    return out;
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn expand(c: vec3<f32>) -> vec3<f32> {
    return c / max(1.0 - max(max(c.r, c.g), c.b), 1e-3);
}

// A tap of the source; the first downsample reads the compressed scene.
fn tap(uv: vec2<f32>) -> vec3<f32> {
    let c = textureSampleLevel(src, samp, uv, 0.0).rgb;
    return select(c, expand(c), u.params.w > 0.5);
}

fn soft_threshold(c: vec3<f32>) -> vec3<f32> {
    let t = u.params.x;
    let k = u.params.y;
    let br = max(max(c.r, c.g), c.b);
    var rq = clamp(br - t + k, 0.0, 2.0 * k);
    rq = rq * rq / (4.0 * k + 1e-4);
    return c * max(rq, br - t) / max(br, 1e-4);
}

// 13-tap downsample (Jimenez, CoD: AW).  The first pass applies the
// threshold and a Karis average so single hot pixels don't sparkle.
@fragment
fn fs_down(in: VsOut) -> @location(0) vec4<f32> {
    let t = u.texel.xy;
    let uv = in.uv;
    let a = tap(uv + t * vec2<f32>(-2.0, -2.0));
    let b = tap(uv + t * vec2<f32>(0.0, -2.0));
    let c = tap(uv + t * vec2<f32>(2.0, -2.0));
    let d = tap(uv + t * vec2<f32>(-2.0, 0.0));
    let e = tap(uv);
    let f = tap(uv + t * vec2<f32>(2.0, 0.0));
    let g = tap(uv + t * vec2<f32>(-2.0, 2.0));
    let h = tap(uv + t * vec2<f32>(0.0, 2.0));
    let i = tap(uv + t * vec2<f32>(2.0, 2.0));
    let j = tap(uv + t * vec2<f32>(-1.0, -1.0));
    let k = tap(uv + t * vec2<f32>(1.0, -1.0));
    let l = tap(uv + t * vec2<f32>(-1.0, 1.0));
    let m = tap(uv + t * vec2<f32>(1.0, 1.0));
    if (u.params.w > 0.5) {
        let g0 = (a + b + d + e) * 0.25;
        let g1 = (b + c + e + f) * 0.25;
        let g2 = (d + e + g + h) * 0.25;
        let g3 = (e + f + h + i) * 0.25;
        let g4 = (j + k + l + m) * 0.25;
        let w0 = 1.0 / (1.0 + luma(g0));
        let w1 = 1.0 / (1.0 + luma(g1));
        let w2 = 1.0 / (1.0 + luma(g2));
        let w3 = 1.0 / (1.0 + luma(g3));
        let w4 = 1.0 / (1.0 + luma(g4));
        let sum = g0 * w0 * 0.125 + g1 * w1 * 0.125 + g2 * w2 * 0.125 + g3 * w3 * 0.125 + g4 * w4 * 0.5;
        let wsum = w0 * 0.125 + w1 * 0.125 + w2 * 0.125 + w3 * 0.125 + w4 * 0.5;
        return vec4<f32>(soft_threshold(sum / wsum), 1.0);
    }
    var col = e * 0.125;
    col = col + (a + c + g + i) * 0.03125;
    col = col + (b + d + f + h) * 0.0625;
    col = col + (j + k + l + m) * 0.125;
    return vec4<f32>(col, 1.0);
}

// 3x3 tent upsample, additively blended into the next larger level.
@fragment
fn fs_up(in: VsOut) -> @location(0) vec4<f32> {
    let t = u.texel.xy;
    let uv = in.uv;
    var col = textureSampleLevel(src, samp, uv, 0.0).rgb * 4.0;
    col = col + textureSampleLevel(src, samp, uv + vec2<f32>(-t.x, 0.0), 0.0).rgb * 2.0;
    col = col + textureSampleLevel(src, samp, uv + vec2<f32>(t.x, 0.0), 0.0).rgb * 2.0;
    col = col + textureSampleLevel(src, samp, uv + vec2<f32>(0.0, -t.y), 0.0).rgb * 2.0;
    col = col + textureSampleLevel(src, samp, uv + vec2<f32>(0.0, t.y), 0.0).rgb * 2.0;
    col = col + textureSampleLevel(src, samp, uv + vec2<f32>(-t.x, -t.y), 0.0).rgb;
    col = col + textureSampleLevel(src, samp, uv + vec2<f32>(t.x, -t.y), 0.0).rgb;
    col = col + textureSampleLevel(src, samp, uv + vec2<f32>(-t.x, t.y), 0.0).rgb;
    col = col + textureSampleLevel(src, samp, uv + vec2<f32>(t.x, t.y), 0.0).rgb;
    return vec4<f32>(col / 16.0, 1.0);
}

// AgX (Sobotka), polynomial fit by Benjamin Wrensch.
fn agx_contrast(x: vec3<f32>) -> vec3<f32> {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - 0.00232;
}

fn agx(c: vec3<f32>) -> vec3<f32> {
    let inset = mat3x3<f32>(
        vec3<f32>(0.842479062253094, 0.0423282422610123, 0.0423756549057051),
        vec3<f32>(0.0784335999999992, 0.878468636469772, 0.0784336),
        vec3<f32>(0.0792237451477643, 0.0791661274605434, 0.879142973793104),
    );
    let min_ev = -12.47393;
    let max_ev = 4.026069;
    var x = inset * max(c, vec3<f32>(1e-10));
    x = clamp(log2(x), vec3<f32>(min_ev), vec3<f32>(max_ev));
    x = (x - min_ev) / (max_ev - min_ev);
    return agx_contrast(x);
}

fn agx_eotf(c: vec3<f32>) -> vec3<f32> {
    let outset = mat3x3<f32>(
        vec3<f32>(1.19687900512017, -0.0528968517574562, -0.0529716355144438),
        vec3<f32>(-0.0980208811401368, 1.15190312990417, -0.0980434501171241),
        vec3<f32>(-0.0990297440797205, -0.0989611768448433, 1.15107367264116),
    );
    return pow(max(outset * c, vec3<f32>(0.0)), vec3<f32>(2.2));
}

// A gentle print look: a touch more contrast, colours left as they are.
fn agx_look(c: vec3<f32>) -> vec3<f32> {
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.06));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3<f32>(0.0031308));
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

const DOF_TAPS: i32 = 32;

// Depth of field. The resolve pass left each pixel's blur circle radius in
// alpha (pixels; negative in front of the focus plane). This gathers over the
// widest circle that reaches the pixel, and a neighbour counts only if its own
// circle reaches back, so sharp things stay sharp beside blurred ones and
// near things blur over what is behind them.
fn depth_of_field(uv: vec2<f32>, frag: vec2<f32>) -> vec3<f32> {
    let t = u.texel.xy;
    let centre = textureSampleLevel(src, samp, uv, 0.0);
    var radius = abs(centre.a);
    // Something nearer and out of focus may spread over this pixel.
    for (var i = 0; i < 8; i = i + 1) {
        let a = f32(i) * 0.7853982 + 0.3;
        let reach = select(4.0, 9.0, i % 2 == 1);
        let fg = -textureSampleLevel(src, samp, uv + vec2<f32>(cos(a), sin(a)) * reach * t, 0.0).a;
        if (fg >= reach * 0.8) {
            radius = max(radius, fg);
        }
    }
    if (radius < 0.6) {
        return expand(centre.rgb);
    }
    let spin = ign(frag) * 6.2831853;
    var sum = expand(centre.rgb);
    var weight = 1.0;
    for (var i = 0; i < DOF_TAPS; i = i + 1) {
        let r = sqrt((f32(i) + 0.5) / f32(DOF_TAPS)) * radius;
        let a = f32(i) * 2.39996323 + spin;
        let s = textureSampleLevel(src, samp, uv + vec2<f32>(cos(a), sin(a)) * r * t, 0.0);
        var spread = abs(s.a);
        // A neighbour behind this pixel cannot blur over it further than the
        // pixel is itself blurred.
        if (s.a > centre.a) {
            spread = min(spread, abs(centre.a));
        }
        let w = smoothstep(r - 1.0, r + 1.0, spread);
        sum = sum + expand(s.rgb) * w;
        weight = weight + w;
    }
    return sum / weight;
}

@fragment
fn fs_composite(in: VsOut) -> @location(0) vec4<f32> {
    let hdr = depth_of_field(in.uv, in.pos.xy);
    let bloom = textureSampleLevel(aux, samp, in.uv, 0.0).rgb;
    var c = hdr + bloom * u.params.z;
    let q = in.uv - vec2<f32>(0.5);
    c = c * (1.0 - u.extra.y * smoothstep(0.35, 0.95, length(q * vec2<f32>(1.1, 1.0))));
    c = agx_eotf(agx_look(agx(c)));
    // Triangular noise in display space: it hides banding in the dark backdrop,
    // and at a little over a level it reads as the fine grain of a sensor,
    // strongest in the mid tones and gone in the highlights.
    let px = in.pos.xy;
    let n = fract(sin(dot(px, vec2<f32>(12.9898, 78.233))) * 43758.5453) + fract(sin(dot(px, vec2<f32>(39.346, 11.135))) * 24634.6345) - 1.0;
    let enc = linear_to_srgb(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)));
    let grain = 1.0 + u.extra.z * (1.0 - smoothstep(0.55, 1.0, luma(enc)));
    let s = clamp(enc + n * grain / 255.0, vec3<f32>(0.0), vec3<f32>(1.0));
    // Display-encoded colour, with its luma in alpha for FXAA.
    return vec4<f32>(s, dot(s, vec3<f32>(0.299, 0.587, 0.114)));
}

fn fxaa_luma(uv: vec2<f32>) -> f32 {
    return textureSampleLevel(src, samp, uv, 0.0).a;
}

// FXAA (Lottes, quality preset): finds edges by luma contrast, walks along
// each one to its ends, and blends across it by how far this pixel is from
// the nearer end. Catches what MSAA can't: shading and SSAO edges, thin
// seams and outlines drawn in the shader.
@fragment
fn fs_fxaa(in: VsOut) -> @location(0) vec4<f32> {
    let t = u.texel.xy;
    let uv = in.uv;
    let centre = textureSampleLevel(src, samp, uv, 0.0);
    let m = centre.a;
    let n = fxaa_luma(uv + vec2<f32>(0.0, -t.y));
    let s = fxaa_luma(uv + vec2<f32>(0.0, t.y));
    let e = fxaa_luma(uv + vec2<f32>(t.x, 0.0));
    let w = fxaa_luma(uv + vec2<f32>(-t.x, 0.0));
    let hi = max(max(max(n, s), max(e, w)), m);
    let lo = min(min(min(n, s), min(e, w)), m);
    let range = hi - lo;
    if (range < max(0.0312, 0.125 * hi)) {
        return vec4<f32>(srgb_to_linear(centre.rgb), 1.0);
    }
    let ne = fxaa_luma(uv + vec2<f32>(t.x, -t.y));
    let nw = fxaa_luma(uv + vec2<f32>(-t.x, -t.y));
    let se = fxaa_luma(uv + vec2<f32>(t.x, t.y));
    let sw = fxaa_luma(uv + vec2<f32>(-t.x, t.y));

    // Sub-pixel aliasing: how much this pixel stands out from its 3x3 average.
    let avg = (2.0 * (n + s + e + w) + ne + nw + se + sw) / 12.0;
    let sub = smoothstep(0.0, 1.0, clamp(abs(avg - m) / range, 0.0, 1.0));
    let sub_blend = sub * sub * 0.75;

    // Edge direction, and which side of it the contrast is on.
    let horz = abs(n + s - 2.0 * m) * 2.0 + abs(ne + se - 2.0 * e) + abs(nw + sw - 2.0 * w);
    let vert = abs(e + w - 2.0 * m) * 2.0 + abs(ne + nw - 2.0 * n) + abs(se + sw - 2.0 * s);
    let is_h = horz >= vert;
    let p_lum = select(e, s, is_h);
    let n_lum = select(w, n, is_h);
    let p_grad = abs(p_lum - m);
    let n_grad = abs(n_lum - m);
    var step_len = select(t.x, t.y, is_h);
    var opposite = p_lum;
    var grad = p_grad;
    if (p_grad < n_grad) {
        step_len = -step_len;
        opposite = n_lum;
        grad = n_grad;
    }

    // Walk both ways along the edge until its contrast ends.
    var edge_uv = uv;
    var along = vec2<f32>(0.0, t.y);
    if (is_h) {
        edge_uv.y = edge_uv.y + step_len * 0.5;
        along = vec2<f32>(t.x, 0.0);
    } else {
        edge_uv.x = edge_uv.x + step_len * 0.5;
    }
    let edge_lum = (m + opposite) * 0.5;
    let limit = grad * 0.25;
    var steps = array<f32, 9>(1.5, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 4.0, 8.0);
    var puv = edge_uv + along;
    var p_delta = fxaa_luma(puv) - edge_lum;
    var p_end = abs(p_delta) >= limit;
    for (var i = 0; i < 9 && !p_end; i = i + 1) {
        puv = puv + along * steps[i];
        p_delta = fxaa_luma(puv) - edge_lum;
        p_end = abs(p_delta) >= limit;
    }
    var nuv = edge_uv - along;
    var n_delta = fxaa_luma(nuv) - edge_lum;
    var n_end = abs(n_delta) >= limit;
    for (var i = 0; i < 9 && !n_end; i = i + 1) {
        nuv = nuv - along * steps[i];
        n_delta = fxaa_luma(nuv) - edge_lum;
        n_end = abs(n_delta) >= limit;
    }
    let p_dist = select(puv.y - uv.y, puv.x - uv.x, is_h);
    let n_dist = select(uv.y - nuv.y, uv.x - nuv.x, is_h);
    let nearest = min(p_dist, n_dist);
    let delta = select(n_delta, p_delta, p_dist <= n_dist);
    var edge_blend = 0.0;
    if ((delta >= 0.0) != (m - edge_lum >= 0.0)) {
        edge_blend = 0.5 - nearest / (p_dist + n_dist);
    }
    let blend = max(sub_blend, edge_blend);
    var out_uv = uv;
    if (is_h) {
        out_uv.y = out_uv.y + step_len * blend;
    } else {
        out_uv.x = out_uv.x + step_len * blend;
    }
    return vec4<f32>(srgb_to_linear(textureSampleLevel(src, samp, out_uv, 0.0).rgb), 1.0);
}
