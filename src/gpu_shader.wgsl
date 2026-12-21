// Twinhaus real-time viewport shader (scene pass).
//
// Outputs linear HDR; bloom and tone mapping happen in post.wgsl.
// Lighting: directional sun with PCSS shadows + fill, up to 16 Hue point
// lights, a procedural room environment (split-sum IBL), analytic contact
// occlusion from entity footprints, emissive fixtures and screens.
// The room is authored in feet; all distances below are in feet.

struct PointLight {
    pos_range: vec4<f32>,      // xyz position, w radius
    color_power: vec4<f32>,    // rgb linear colour, w power
};

// Footprint box of a movable entity, for contact occlusion.
struct AoBox {
    a: vec4<f32>,              // centre x, centre z, half x, half z
    b: vec4<f32>,              // cos yaw, sin yaw, min y, max y
    c: vec4<f32>,              // strength, entity index, -, -
};

// A window as a rectangle of sky: centre and half extents, u x v into the room.
struct WindowLight {
    center: vec4<f32>,
    u: vec4<f32>,
    v: vec4<f32>,
};

struct Globals {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,     // xyz eye, w focus distance (feet)
    sun_dir: vec4<f32>,        // xyz direction to the sun, w intensity
    sun_color: vec4<f32>,
    fill_dir: vec4<f32>,
    fill_color: vec4<f32>,
    ambient_sky: vec4<f32>,    // rgb, w blur circle radius at infinity (pixels)
    ambient_ground: vec4<f32>, // rgb, w pixels per radian at the screen centre
    shadow_matrix: mat4x4<f32>,
    params: vec4<f32>,         // exposure, time, point_count, aspect
    screen: vec4<f32>,         // width, height, 1/width, 1/height
    sel_rect: vec4<f32>,       // selected footprint: centre u, centre v, half u, half v
    sel_info: vec4<f32>,       // cos yaw, sin yaw, plane coordinate, axis (0 floor, 1 wall x, 2 wall z, -1 none)
    sel_ring: vec4<f32>,       // ring radius, yaw, ring active, pulse
    hov_rect: vec4<f32>,
    hov_info: vec4<f32>,
    misc: vec4<f32>,           // layout grid, box count, shadow texel, penumbra scale
    accent: vec4<f32>,         // selection colour
    sky_windows: vec4<f32>,    // daylight sky rgb, window count
    windows: array<WindowLight, 4>,
    points: array<PointLight, 16>,
    boxes: array<AoBox, 24>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;

struct Material {
    base_color: vec4<f32>,
    emissive: vec4<f32>,       // rgb, strength
    params: vec4<f32>,         // metallic, roughness, normal_scale, occlusion_strength
    uv: vec4<f32>,             // offset.xy, scale.xy
    extra: vec4<f32>,          // uv_rotation, alpha_cutoff, alpha_blend, double_sided
};

@group(1) @binding(0) var<uniform> m: Material;
@group(1) @binding(1) var base_tex: texture_2d<f32>;
@group(1) @binding(2) var tex_sampler: sampler;
@group(1) @binding(3) var normal_tex: texture_2d<f32>;
@group(1) @binding(4) var emissive_tex: texture_2d<f32>;
@group(1) @binding(5) var occlusion_tex: texture_2d<f32>;
@group(1) @binding(6) var metal_rough_tex: texture_2d<f32>;   // glTF: G roughness, B metalness

// Group 3. The scene pass gets the blurred occlusion; the SSAO passes get the
// prepass outputs. Distinct binding numbers keep every layout valid against
// this one module.
@group(3) @binding(0) var ssao_tex: texture_2d<f32>;
@group(3) @binding(1) var env_tex: texture_2d<f32>;
@group(3) @binding(2) var ao_sampler: sampler;
@group(3) @binding(3) var gbuf_normal: texture_2d<f32>;
@group(3) @binding(4) var gbuf_depth: texture_depth_2d;
@group(3) @binding(5) var ao_raw: texture_2d<f32>;
// The resolve pass: the lit scene (compressed, see resolve_safe) and its blur
// pyramid, which starts at half size.
@group(3) @binding(6) var scene_tex: texture_2d<f32>;
@group(3) @binding(7) var scene_mips: texture_2d<f32>;

// Per-entity transform + state. One 256-byte slot per entity.
struct Draw {
    model: mat4x4<f32>,
    normal_mat: mat4x4<f32>,
    flags: vec4<f32>,          // selected, hover, emissive scale (screen power), screen reveal 0..1
    info: vec4<f32>,           // entity index, -, -, -
    tint: vec4<f32>,           // Hue light colour (linear rgb), emissive strength
};

@group(2) @binding(0) var<uniform> d: Draw;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec3<f32>,
    @location(3) bitangent: vec3<f32>,
    @location(4) uv: vec2<f32>,
    @location(5) raw_uv: vec2<f32>,
};

fn uv_transform(uv: vec2<f32>) -> vec2<f32> {
    let r = m.extra.x;
    let c = cos(r);
    let s = sin(r);
    let p = vec2<f32>(uv.x * c - uv.y * s, uv.x * s + uv.y * c);
    return p * m.uv.zw + m.uv.xy;
}

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let wp = d.model * vec4<f32>(in.pos, 1.0);
    let n = normalize((d.normal_mat * vec4<f32>(in.normal, 0.0)).xyz);
    let t = normalize((d.model * vec4<f32>(in.tangent.xyz, 0.0)).xyz);
    var out: VsOut;
    out.clip = g.view_proj * wp;
    out.world = wp.xyz;
    out.normal = n;
    out.tangent = t;
    out.bitangent = cross(n, t) * in.tangent.w;
    out.uv = uv_transform(in.uv);
    out.raw_uv = in.uv;
    return out;
}

@vertex
fn vs_shadow(@location(0) pos: vec3<f32>) -> @builtin(position) vec4<f32> {
    // shadow_matrix ends in map uv and depth (for sampling); the rasteriser
    // wants clip space, so undo the uv bias here.
    let c = g.shadow_matrix * d.model * vec4<f32>(pos, 1.0);
    return vec4<f32>(c.x * 2.0 - 1.0, 1.0 - c.y * 2.0, c.z, c.w);
}

@vertex
fn vs_sky(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    var p = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    return vec4<f32>(p[i], 1.0, 1.0);
}

const PI = 3.14159265359;

fn distribution_ggx(no_h: f32, alpha: f32) -> f32 {
    let a2 = alpha * alpha;
    let dd = no_h * no_h * (a2 - 1.0) + 1.0;
    return a2 / max(PI * dd * dd, 1e-5);
}

fn visibility_smith(no_v: f32, no_l: f32, roughness: f32) -> f32 {
    let k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
    let gv = no_v / (no_v * (1.0 - k) + k);
    let gl = no_l / (no_l * (1.0 - k) + k);
    return gv * gl;
}

fn fresnel_schlick(cos_theta: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - cos_theta, 0.0, 1.0), 5.0);
}

fn shade_brdf(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, albedo: vec3<f32>, metallic: f32, roughness: f32) -> vec3<f32> {
    let h = normalize(v + l);
    let no_v = max(dot(n, v), 1e-4);
    let no_l = max(dot(n, l), 0.0);
    let no_h = max(dot(n, h), 0.0);
    let alpha = max(roughness * roughness, 0.002);
    let dist = distribution_ggx(no_h, alpha);
    let vis = visibility_smith(no_v, no_l, alpha);
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    let f = fresnel_schlick(max(dot(h, v), 0.0), f0);
    let spec = dist * vis * f / (4.0 * no_v * no_l + 1e-4);
    let kd = (vec3<f32>(1.0) - f) * (1.0 - metallic);
    return kd * albedo / PI + spec;
}

// Karis' analytic approximation of the split-sum environment BRDF.
fn env_brdf(f0: vec3<f32>, roughness: f32, no_v: f32) -> vec3<f32> {
    let c0 = vec4<f32>(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let r = roughness * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * no_v)) * r.x + r.y;
    let ab = vec2<f32>(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + ab.y;
}

fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

const POISSON = array<vec2<f32>, 16>(
    vec2<f32>(-0.94201624, -0.39906216), vec2<f32>(0.94558609, -0.76890725),
    vec2<f32>(-0.09418410, -0.92938870), vec2<f32>(0.34495938, 0.29387760),
    vec2<f32>(-0.91588581, 0.45771432), vec2<f32>(-0.81544232, -0.87912464),
    vec2<f32>(-0.38277543, 0.27676845), vec2<f32>(0.97484398, 0.75648379),
    vec2<f32>(0.44323325, -0.97511554), vec2<f32>(0.53742981, -0.47373420),
    vec2<f32>(-0.26496911, -0.41893023), vec2<f32>(0.79197514, 0.19090188),
    vec2<f32>(-0.24188840, 0.99706507), vec2<f32>(-0.81409955, 0.91437590),
    vec2<f32>(0.19984126, 0.78641367), vec2<f32>(0.14383161, -0.14100790),
);

// Matches the sun softness in fit_shadow.
const SUN_SOFTNESS: f32 = 0.045;

fn vogel(i: i32, count: i32) -> vec2<f32> {
    let r = sqrt((f32(i) + 0.5) / f32(count));
    let a = f32(i) * 2.39996323;
    return vec2<f32>(cos(a), sin(a)) * r;
}

// PCSS: blocker search, then a rotated disk PCF whose radius grows with
// the receiver/blocker distance (contact-hardening sun shadows).
fn shadow_visibility(world: vec3<f32>, n: vec3<f32>, frag: vec2<f32>) -> f32 {
    // Offset grows at grazing angles, where a wide filter reaches off the plane.
    let ndl = max(dot(n, normalize(g.sun_dir.xyz)), 0.05);
    let tan_theta = min(sqrt(1.0 - ndl * ndl) / ndl, 4.0);
    let p = world + n * (0.03 + 0.03 * tan_theta);
    let c = g.shadow_matrix * vec4<f32>(p, 1.0);
    let uv = c.xy;
    let z = c.z;
    if (uv.x <= 0.0 || uv.x >= 1.0 || uv.y <= 0.0 || uv.y >= 1.0 || z >= 1.0) {
        return 1.0;
    }
    let texel = g.misc.z;
    let dims = vec2<f32>(textureDimensions(shadow_map));
    let a = ign(frag) * 6.2831853;
    let rot = mat2x2<f32>(cos(a), sin(a), -sin(a), cos(a));

    var blockers = 0.0;
    var depth_sum = 0.0;
    for (var i = 0; i < 12; i = i + 1) {
        let o = rot * vogel(i, 12) * texel * 36.0;
        let coord = vec2<i32>(clamp((uv + o) * dims, vec2<f32>(0.0), dims - 1.0));
        let dz = textureLoad(shadow_map, coord, 0);
        if (dz < z - 0.0008) {
            blockers = blockers + 1.0;
            depth_sum = depth_sum + dz;
        }
    }
    if (blockers < 0.5) {
        return 1.0;
    }
    let avg = depth_sum / blockers;
    // misc.w converts a depth difference into a penumbra width in shadow-map
    // uv (depth range * sun softness / frustum width, set on the CPU).
    let radius = clamp((z - avg) * g.misc.w, 1.2 * texel, 42.0 * texel);
    // Depth bias that follows the filter across a slanted receiver.
    let bias = 0.0006 + radius * (SUN_SOFTNESS / g.misc.w) * tan_theta;
    var sum = 0.0;
    for (var i = 0; i < 28; i = i + 1) {
        let o = rot * vogel(i, 28) * radius;
        sum = sum + textureSampleCompareLevel(shadow_map, shadow_sampler, uv + o, z - bias);
    }
    return sum / 28.0;
}

fn sd_box2(p: vec2<f32>, h: vec2<f32>) -> f32 {
    let q = abs(p) - h;
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0);
}

// Soft occlusion where furniture meets the surface it stands on, plus a
// gentler term on nearby walls.  Driven by live footprints, so it follows
// dragged furniture.
fn contact_occlusion(p: vec3<f32>, n: vec3<f32>) -> f32 {
    var occ = 0.0;
    let count = u32(g.misc.y);
    let me = d.info.x;
    for (var i = 0u; i < count; i = i + 1u) {
        let bx = g.boxes[i];
        if (abs(bx.c.y - me) < 0.5) {
            continue;
        }
        let rel = p.xz - bx.a.xy;
        let local = vec2<f32>(rel.x * bx.b.x - rel.y * bx.b.y, rel.x * bx.b.y + rel.y * bx.b.x);
        let dist = sd_box2(local, bx.a.zw);
        let h = bx.b.w - bx.b.z;
        let reach = clamp(0.22 + h * 0.16, 0.22, 0.85);
        if (n.y > 0.6) {
            let near_base = 1.0 - smoothstep(0.02, 0.16, abs(p.y - bx.b.z));
            let o = (1.0 - smoothstep(-0.06, reach, dist)) * near_base;
            occ = max(occ, o * bx.c.x);
        } else if (abs(n.y) < 0.5 && p.y < bx.b.w + 0.3 && p.y > bx.b.z - 0.05) {
            // walls: fade with distance from the box, only on faces looking at it
            // and with height, so the shade has no edge along the top
            let top = 1.0 - smoothstep(bx.b.w - min(h * 0.6, 1.6), bx.b.w + 0.3, p.y);
            let o = (1.0 - smoothstep(0.0, reach * 1.4, dist)) * top;
            occ = max(occ, o * bx.c.x * 0.45);
        }
    }
    return 1.0 - occ;
}

// Plane coordinates for an outline: floor/ceiling use xz, the left wall zy,
// the back wall xy.  Returns (u, v, distance off the plane).
fn plane_coords(p: vec3<f32>, axis: f32, plane: f32) -> vec3<f32> {
    if (axis < 0.5) {
        return vec3<f32>(p.x, p.z, abs(p.y - plane));
    } else if (axis < 1.5) {
        return vec3<f32>(p.z, p.y, abs(p.x - plane));
    }
    return vec3<f32>(p.x, p.y, abs(p.z - plane));
}

fn footprint_outline(p: vec3<f32>, rect: vec4<f32>, info: vec4<f32>, width: f32) -> vec2<f32> {
    if (info.w < -0.5) {
        return vec2<f32>(0.0);
    }
    let pc = plane_coords(p, info.w, info.z);
    if (pc.z > 0.14) {
        return vec2<f32>(0.0);
    }
    let rel = pc.xy - rect.xy;
    let local = vec2<f32>(rel.x * info.x - rel.y * info.y, rel.x * info.y + rel.y * info.x);
    let dist = sd_box2(local, rect.zw);
    let line = 1.0 - smoothstep(width * 0.4, width, abs(dist - 0.09));
    let fill = (1.0 - smoothstep(0.0, 0.09, dist)) * 0.18;
    return vec2<f32>(line, fill);
}

// The room light probe (an equirect panorama normalised to mean 1), blurred
// by roughness through its mip chain. u = 0.5 looks at the back wall.
fn env_probe(dir: vec3<f32>, roughness: f32) -> vec3<f32> {
    let uv = vec2<f32>(atan2(dir.x, -dir.z) / 6.2831853 + 0.5, acos(clamp(dir.y, -1.0, 1.0)) / PI);
    let levels = f32(textureNumLevels(env_tex));
    let lod = clamp(roughness * (levels - 3.0), 0.0, max(levels - 1.0, 0.0));
    return textureSampleLevel(env_tex, ao_sampler, uv, lod).rgb;
}

// How much of the probe's shape shows through the ambient level.
const PROBE_MIX: f32 = 0.85;

// Environment: the room's bounce light (sky/ground ambient from daylight and
// the Hue lights, computed on the CPU every frame), shaped by the light probe.
// Metals see the whole probe. Dielectrics see it blurred, with its peaks
// capped, along the smooth surface normal (`smooth_dir`): a varnished desk
// reflecting probe detail through its normal map reads as corrugation, and
// the peaks wash out dark screens at daylight ambient levels.
fn env_radiance(dir: vec3<f32>, roughness: f32, world: vec3<f32>, metallic: f32, smooth_dir: vec3<f32>) -> vec3<f32> {
    let up = dir.y;
    var c = mix(g.ambient_ground.rgb * 1.3, g.ambient_sky.rgb, smoothstep(-0.55, 0.65, up));
    let probe = mix(min(env_probe(smooth_dir, sqrt(roughness)), vec3<f32>(1.25)), env_probe(dir, roughness), metallic);
    c = c * mix(vec3<f32>(1.0), probe, PROBE_MIX);
    // Broad reflections of the fixtures (what the foil walls mostly show).
    let count = u32(g.params.z);
    let sharp = mix(48.0, 3.0, roughness);
    for (var i = 0u; i < count; i = i + 1u) {
        let lp = g.points[i];
        let delta = lp.pos_range.xyz - world;
        let dist2 = max(dot(delta, delta), 0.5);
        let lobe = pow(max(dot(dir, delta * inverseSqrt(dist2)), 0.0), sharp) * (sharp + 2.0) / (2.0 * PI);
        c = c + lp.color_power.rgb * lp.color_power.w * lobe / (dist2 + 4.0) * 0.12;
    }
    return c;
}

// How much of the hemisphere above `n` at `p` a window fills, cosine weighted
// (Lambert's polygon formula). Zero from outside the room.
fn window_form_factor(p: vec3<f32>, n: vec3<f32>, w: WindowLight) -> f32 {
    let c = w.center.xyz - p;
    if (dot(c, cross(w.u.xyz, w.v.xyz)) >= 0.0) {
        return 0.0;
    }
    let quad = array<vec3<f32>, 4>(c - w.u.xyz - w.v.xyz, c - w.u.xyz + w.v.xyz, c + w.u.xyz + w.v.xyz, c + w.u.xyz - w.v.xyz);
    // Clip to the hemisphere above the surface, or the part of the window
    // below the horizon would subtract from the part it can see.
    var corners: array<vec3<f32>, 5>;
    var count = 0;
    for (var i = 0; i < 4; i = i + 1) {
        let a = quad[i];
        let b = quad[(i + 1) % 4];
        let da = dot(a, n);
        let db = dot(b, n);
        if (da > 0.0) {
            corners[count] = a;
            count = count + 1;
        }
        if ((da > 0.0) != (db > 0.0)) {
            corners[count] = a + (b - a) * (da / (da - db));
            count = count + 1;
        }
    }
    if (count < 3) {
        return 0.0;
    }
    for (var i = 0; i < count; i = i + 1) {
        corners[i] = corners[i] / max(length(corners[i]), 1e-4);
    }
    var sum = 0.0;
    for (var i = 0; i < count; i = i + 1) {
        let a = corners[i];
        let b = corners[(i + 1) % count];
        let x = cross(a, b);
        let len = length(x);
        if (len > 1e-5) {
            sum = sum + acos(clamp(dot(a, b), -1.0, 1.0)) * dot(x / len, n);
        }
    }
    return max(sum / (2.0 * PI), 0.0);
}

// What a window looks out on: a bright sky, warmer towards the horizon, that
// over-exposes a little from indoors the way it does in a photograph.
fn window_sky(dir: vec3<f32>) -> vec3<f32> {
    let horizon = g.sky_windows.rgb * vec3<f32>(9.0, 8.0, 6.5);
    let zenith = g.sky_windows.rgb * vec3<f32>(4.5, 5.0, 6.5);
    let sky = mix(horizon, zenith, smoothstep(-0.1, 0.7, dir.y));
    let sun = pow(max(dot(dir, normalize(g.sun_dir.xyz)), 0.0), 24.0) * g.sun_color.rgb * g.sun_dir.w * 0.6;
    return sky + sun;
}

// Occlusion with the light that bounces back out of a crevice (Jimenez et al.,
// 2016): pale surfaces keep more of it, so white cabinets shade in grey rather
// than dirt, and coloured ones keep their colour in the shade.
fn multi_bounce(ao: f32, albedo: vec3<f32>) -> vec3<f32> {
    let a = 2.0404 * albedo - 0.3324;
    let b = -4.7951 * albedo + 0.6417;
    let c = 2.7552 * albedo + 0.6903;
    return max(vec3<f32>(ao), ((ao * a + b) * ao + c) * ao);
}

// MSAA averages samples before tone mapping, so a lamp-lit edge against a dark
// wall resolves to a too-bright pixel and still looks stepped. Writing
// c / (1 + max(c)) makes the average happen in a tone-mapped space; post.wgsl
// expands it back after the resolve.
fn resolve_safe(c: vec3<f32>) -> vec3<f32> {
    let k = max(c, vec3<f32>(0.0));
    return k / (1.0 + max(max(k.r, k.g), k.b));
}

@fragment
fn fs_main(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // Sample everything up front (uniform control flow), then branch.
    let base_sample = textureSample(base_tex, tex_sampler, in.uv) * m.base_color;
    let nm_sample = textureSample(normal_tex, tex_sampler, in.uv).xy * 2.0 - 1.0;
    let emissive_sample = textureSample(emissive_tex, tex_sampler, in.uv).rgb;
    let ao_sample = textureSample(occlusion_tex, tex_sampler, in.uv).r;
    let mr_sample = textureSample(metal_rough_tex, tex_sampler, in.uv);

    // Layout grid: computed unconditionally so the derivatives stay uniform.
    let grid_uv = in.world.xz;
    let grid_w = fwidth(grid_uv) * 1.2;
    let grid_d = abs(fract(grid_uv + 0.5) - 0.5);
    let grid_line = 1.0 - min(smoothstep(vec2<f32>(0.0), grid_w, grid_d).x, smoothstep(vec2<f32>(0.0), grid_w, grid_d).y);
    // Specular anti-aliasing (Tokuyoshi and Kaplanyan): where the normal turns
    // a lot within one pixel, widen the highlight so it doesn't sparkle.
    let dn_x = dpdx(in.normal);
    let dn_y = dpdy(in.normal);
    let normal_var = min(0.5 * (dot(dn_x, dn_x) + dot(dn_y, dn_y)), 0.18);

    if (m.extra.y > 0.0 && base_sample.a < m.extra.y) {
        discard;
    }

    var n = normalize(in.normal);
    if (!front && m.extra.w > 0.5) {
        n = -n;
    }
    let t = normalize(in.tangent);
    let b = normalize(in.bitangent);
    // Normal maps may be two-channel (BC5): rebuild z.
    let nxy = nm_sample * m.params.z;
    let nz = sqrt(clamp(1.0 - dot(nm_sample, nm_sample), 0.0, 1.0));
    let nn = normalize(mat3x3<f32>(t, b, n) * vec3<f32>(nxy, nz));

    let albedo = max(base_sample.rgb, vec3<f32>(0.0));
    let metallic = clamp(m.params.x * mr_sample.b, 0.0, 1.0);
    let rough_base = clamp(m.params.y * mr_sample.g, 0.045, 1.0);
    let roughness = sqrt(sqrt(clamp(rough_base * rough_base * rough_base * rough_base + normal_var, 0.0, 1.0)));
    let v = normalize(g.camera_pos.xyz - in.world);
    let no_v = max(dot(nn, v), 1e-4);
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);

    let contact = contact_occlusion(in.world, nn);
    var lit = vec3<f32>(0.0);

    let sun_intensity = g.sun_dir.w;
    if (sun_intensity > 0.001) {
        let l = normalize(g.sun_dir.xyz);
        let ndl = max(dot(nn, l), 0.0);
        if (ndl > 0.0) {
            let vis = shadow_visibility(in.world, n, in.clip.xy);
            lit = lit + shade_brdf(nn, v, l, albedo, metallic, roughness) * g.sun_color.rgb * sun_intensity * ndl * vis;
        }
    }

    let fill_intensity = g.fill_dir.w;
    if (fill_intensity > 0.001) {
        let l = normalize(g.fill_dir.xyz);
        let ndl = max(dot(nn, l), 0.0);
        lit = lit + shade_brdf(nn, v, l, albedo, metallic, roughness) * g.fill_color.rgb * fill_intensity * ndl * contact;
    }

    let count = u32(g.params.z);
    var hue = vec3<f32>(0.0);
    for (var i = 0u; i < count; i = i + 1u) {
        let p = g.points[i];
        let delta = p.pos_range.xyz - in.world;
        let dist2 = max(dot(delta, delta), 0.08);
        let radius = max(p.pos_range.w, 0.1);
        let window = clamp(1.0 - dist2 / (radius * radius), 0.0, 1.0);
        let atten = window * window / (dist2 + 0.18);
        let l = delta * inverseSqrt(dist2);
        let ndl = max(dot(nn, l), 0.0);
        if (ndl > 0.0 && atten > 0.0001) {
            hue = hue + shade_brdf(nn, v, l, albedo, metallic, roughness) * p.color_power.rgb * p.color_power.w * ndl * atten;
        }
    }
    // Lamps cast no shadow maps, so occlusion stands in for their contact shadow.
    let ssao = textureSampleLevel(ssao_tex, ao_sampler, in.clip.xy * g.screen.zw, 0.0).r;
    lit = lit + hue * mix(1.0, min(contact, ssao), 0.6);

    // Image-based ambient: diffuse gradient + split-sum specular.
    let tex_ao = 1.0 + m.params.w * (ao_sample - 1.0);
    let occlusion = tex_ao * min(contact, ssao);
    let up = nn.y * 0.5 + 0.5;
    // The probe stays out of this term: its upper half runs about twice the
    // lower, which would count the sky/ground gradient here a second time.
    let irradiance = mix(g.ambient_ground.rgb, g.ambient_sky.rgb, up);
    let fr = fresnel_schlick(no_v, f0);
    let kd = (vec3<f32>(1.0) - fr) * (1.0 - metallic);
    var colour = lit + kd * albedo * irradiance * multi_bounce(occlusion, albedo);
    // Sky through the windows, softly shaded by whatever stands close by.
    var sky_fill = 0.0;
    for (var i = 0u; i < u32(g.sky_windows.w); i = i + 1u) {
        sky_fill = sky_fill + window_form_factor(in.world, nn, g.windows[i]);
    }
    colour = colour + kd * albedo * g.sky_windows.rgb * 6.0 * sky_fill * mix(vec3<f32>(1.0), multi_bounce(min(contact, ssao), albedo), 0.7);
    let r = reflect(-v, nn);
    let spec_occ = clamp(pow(no_v + occlusion, exp2(-16.0 * roughness - 1.0)) - 1.0 + occlusion, 0.0, 1.0);
    colour = colour + env_radiance(r, roughness, in.world, metallic, reflect(-v, n)) * env_brdf(f0, roughness, no_v) * spec_occ;

    // Emissive: Hue fixtures through the material, screens scaled by power.
    var emissive = max(emissive_sample, vec3<f32>(0.0)) * m.emissive.rgb * m.emissive.w;
    if (m.emissive.w < -1.5) {
        emissive = window_sky(-v);
    } else if (m.emissive.w < 0.0) {
        // Hue fixture: colour and brightness come from this entity's light.
        emissive = d.tint.rgb * d.tint.w;
    }
    let power = d.flags.z;
    let reveal = d.flags.w;
    if (reveal < 0.999) {
        // CRT-style warm-up: light blooms from the centre outwards.
        let q = (in.raw_uv - vec2<f32>(0.5)) * vec2<f32>(1.0, 0.62);
        let edge = reveal * 0.9;
        let mask = 1.0 - smoothstep(edge - 0.12, edge, length(q));
        let flash = 1.0 + 3.0 * (1.0 - reveal) * mask;
        emissive = (emissive * mask + vec3<f32>(0.55, 0.62, 0.75) * mask * (1.0 - reveal) * 0.6) * flash;
    }
    colour = colour + emissive * power;

    // Selection / hover: fresnel rim on the object itself...
    let rim = pow(1.0 - no_v, 4.0);
    let pulse = 0.75 + 0.25 * sin(g.params.y * 3.2);
    if (d.flags.x > 0.5) {
        colour = colour + g.accent.rgb * (rim * 0.55 * pulse + 0.006);
    } else if (d.flags.y > 1.5) {
        // Just built by the agent: a warm materialising glow that fades out.
        let a = clamp(d.flags.y - 2.0, 0.0, 1.0);
        colour = colour + g.accent.rgb * (rim * 1.6 + 0.12) * a;
    } else if (d.flags.y > 0.5) {
        colour = colour + vec3<f32>(0.62, 0.80, 1.0) * rim * 0.35;
    }

    // ...and a footprint outline + rotation ring on what it stands on.
    let sel = footprint_outline(in.world, g.sel_rect, g.sel_info, 0.03);
    colour = colour + g.accent.rgb * (sel.x * 2.2 * pulse + sel.y * 0.5);
    let hov = footprint_outline(in.world, g.hov_rect, g.hov_info, 0.025);
    colour = colour + vec3<f32>(0.62, 0.80, 1.0) * (hov.x * 0.9 + hov.y * 0.2);
    if (g.sel_ring.z > 0.5 && g.sel_info.w < 0.5) {
        let pc = plane_coords(in.world, 0.0, g.sel_info.z);
        if (pc.z < 0.14) {
            let rel = pc.xy - g.sel_rect.xy;
            let dist = length(rel);
            let ring = 1.0 - smoothstep(0.012, 0.03, abs(dist - g.sel_ring.x));
            let knob_dir = vec2<f32>(sin(g.sel_ring.y), cos(g.sel_ring.y));
            let knob = 1.0 - smoothstep(0.13, 0.16, length(rel - knob_dir * g.sel_ring.x));
            let knob_core = 1.0 - smoothstep(0.04, 0.06, length(rel - knob_dir * g.sel_ring.x));
            colour = colour + g.accent.rgb * (ring * 0.9 + knob * 1.2 * pulse * g.sel_ring.w) + vec3<f32>(1.0) * knob_core * 1.5;
        }
    }

    if (g.misc.x > 0.5 && in.world.y < 0.06 && nn.y > 0.8) {
        colour = colour + vec3<f32>(0.40, 0.33, 0.24) * grid_line * 0.22;
    }

    return vec4<f32>(resolve_safe(colour * g.params.x), base_sample.a);
}

// ---- normals prepass and screen-space ambient occlusion -------------------------

@fragment
fn fs_prepass(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let a = textureSample(base_tex, tex_sampler, in.uv).a * m.base_color.a;
    let mr = textureSample(metal_rough_tex, tex_sampler, in.uv);
    if (m.extra.y > 0.0 && a < m.extra.y) {
        discard;
    }
    var n = normalize(in.normal);
    if (!front) {
        n = -n;
    }
    // Alpha carries the roughness for the resolve pass, plus 2 on metals
    // (they keep the light probe and take no screen-space reflection).
    let rough = clamp(m.params.y * mr.g, 0.045, 1.0);
    return vec4<f32>(n, rough + select(0.0, 2.0, m.params.x * mr.b > 0.5));
}

fn world_at(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let w = g.inv_view_proj * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    return w.xyz / w.w;
}

const AO_KERNEL = array<vec3<f32>, 12>(
    vec3<f32>(0.0398, 0.0000, 0.2017),
    vec3<f32>(-0.0551, 0.0504, 0.2093),
    vec3<f32>(0.0095, -0.1082, 0.2252),
    vec3<f32>(0.0904, 0.1180, 0.2477),
    vec3<f32>(-0.1950, -0.0345, 0.2750),
    vec3<f32>(0.2184, -0.1389, 0.3050),
    vec3<f32>(-0.0864, 0.3215, 0.3349),
    vec3<f32>(-0.1943, -0.3742, 0.3617),
    vec3<f32>(0.4947, 0.1807, 0.3809),
    vec3<f32>(-0.6004, 0.2478, 0.3859),
    vec3<f32>(0.3358, -0.7176, 0.3648),
    vec3<f32>(0.2870, 0.9150, 0.2837),
);

// Hemisphere occlusion in world space (feet) at half size: samples around the
// surface are projected to the screen and compared with the prepass depth.
@fragment
fn fs_ssao(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(gbuf_depth));
    let size = vec2<f32>(dims);
    let full = min(vec2<i32>(pos.xy * 2.0), dims - 1);
    let depth = textureLoad(gbuf_depth, full, 0);
    if (depth >= 1.0) {
        return vec4<f32>(1.0);
    }
    let p = world_at((vec2<f32>(full) + 0.5) / size, depth);
    let n = normalize(textureLoad(gbuf_normal, full, 0).xyz);
    let eye = g.camera_pos.xyz;
    let dist = length(p - eye);
    let radius = clamp(dist * 0.05, 0.3, 1.2);
    let a = ign(pos.xy) * 6.2831853;
    let helper = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(n.y) > 0.9);
    let t0 = normalize(cross(n, helper));
    let b0 = cross(n, t0);
    let t = t0 * cos(a) + b0 * sin(a);
    let b = cross(n, t);
    var occ = 0.0;
    for (var i = 0; i < 12; i = i + 1) {
        let k = AO_KERNEL[i];
        let s = p + n * 0.02 + (t * k.x + b * k.y + n * k.z) * radius;
        let c = g.view_proj * vec4<f32>(s, 1.0);
        if (c.w <= 0.001) {
            continue;
        }
        let ndc = c.xyz / c.w;
        let suv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        if (suv.x <= 0.0 || suv.y <= 0.0 || suv.x >= 1.0 || suv.y >= 1.0) {
            continue;
        }
        let sd = textureLoad(gbuf_depth, vec2<i32>(suv * size), 0);
        let scene_d = length(world_at(suv, sd) - eye);
        let sample_d = length(s - eye);
        // Only nearby occluders count (no halos from distant foreground objects).
        let range = smoothstep(0.0, 1.0, radius / max(abs(dist - scene_d), 1e-3));
        occ = occ + select(0.0, 1.0, scene_d < sample_d - 0.03) * range;
    }
    // Strength trimmed by eye: stronger reads as dirt along box edges.
    let ao = clamp(1.0 - occ / 12.0 * 1.25, 0.0, 1.0);
    return vec4<f32>(ao, ao, ao, 1.0);
}

// 5x5 depth-aware blur of the raw AO (keeps edges between near and far surfaces).
@fragment
fn fs_ssao_blur(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(gbuf_depth));
    let size = vec2<f32>(dims);
    let half_dims = vec2<i32>(textureDimensions(ao_raw));
    let c = vec2<i32>(pos.xy);
    let eye = g.camera_pos.xyz;
    let fc = min(c * 2, dims - 1);
    let z0 = length(world_at((vec2<f32>(fc) + 0.5) / size, textureLoad(gbuf_depth, fc, 0)) - eye);
    var sum = 0.0;
    var wsum = 0.0;
    for (var y = -2; y <= 2; y = y + 1) {
        for (var x = -2; x <= 2; x = x + 1) {
            let q = clamp(c + vec2<i32>(x, y), vec2<i32>(0), half_dims - 1);
            let fq = min(q * 2, dims - 1);
            let zq = length(world_at((vec2<f32>(fq) + 0.5) / size, textureLoad(gbuf_depth, fq, 0)) - eye);
            let w = exp(-abs(zq - z0) / max(z0 * 0.02, 0.05));
            sum = sum + textureLoad(ao_raw, q, 0).r * w;
            wsum = wsum + w;
        }
    }
    let ao = sum / max(wsum, 1e-4);
    return vec4<f32>(ao, ao, ao, 1.0);
}

// ---- resolve: screen-space reflections and the blur circle ------------------------

fn expand_scene(c: vec3<f32>) -> vec3<f32> {
    return c / max(1.0 - max(max(c.r, c.g), c.b), 1e-3);
}

// Largest blur circle radius, in pixels (post.wgsl gathers over it).
const MAX_COC: f32 = 12.0;
const SSR_STEPS: i32 = 32;
// How far a reflection ray looks, in feet: about a room.
const SSR_REACH: f32 = 16.0;

// Runs after the scene pass, on the resolved picture. Glossy surfaces get a
// reflection of whatever is on screen (a ray marched against the prepass
// depth, blurred by roughness through the scene's blur pyramid), in place of
// the flat ambient the scene pass gave them. Alpha carries the signed blur
// circle of a real lens focused at the orbit target, for post.wgsl.
@fragment
fn fs_resolve(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(gbuf_depth));
    let size = vec2<f32>(dims);
    let px = min(vec2<i32>(pos.xy), dims - 1);
    let uv = pos.xy / size;
    let base = textureLoad(scene_tex, px, 0).rgb;
    let depth = textureLoad(gbuf_depth, px, 0);
    if (depth >= 1.0) {
        return vec4<f32>(base, 0.0);
    }
    let eye = g.camera_pos.xyz;
    let p = world_at(uv, depth);
    let to_p = p - eye;
    let dist = max(length(to_p), 1e-3);
    // Negative in front of the focus plane, positive behind it.
    let coc = clamp(g.ambient_sky.w * (dist - g.camera_pos.w) / dist, -MAX_COC, MAX_COC);

    let gb = textureLoad(gbuf_normal, px, 0);
    let rough = gb.a;
    // Metals (alpha above 2) and matt surfaces keep what the scene pass drew.
    let gloss = 1.0 - smoothstep(0.5, 0.85, rough);
    if (rough > 1.5 || gloss <= 0.0) {
        return vec4<f32>(base, coc);
    }
    let n = normalize(gb.xyz);
    let v = -to_p / dist;
    let no_v = max(dot(n, v), 1e-4);
    let r = reflect(-v, n);
    // A ray coming back at the camera can only hit what the camera cannot see.
    let facing = 1.0 - smoothstep(0.25, 0.7, dot(r, v));
    if (facing <= 0.0) {
        return vec4<f32>(base, coc);
    }

    // Steps grow with distance: fine near the contact, coarse across the room.
    let origin = p + n * 0.03;
    var t_prev = 0.02;
    var t_hit = -1.0;
    var step_len = 0.0;
    for (var i = 0; i < SSR_STEPS; i = i + 1) {
        let f = (f32(i) + 1.0) / f32(SSR_STEPS);
        let t = 0.02 + SSR_REACH * f * f;
        let s = origin + r * t;
        let c = g.view_proj * vec4<f32>(s, 1.0);
        if (c.w <= 0.001) {
            break;
        }
        let ndc = c.xy / c.w;
        if (abs(ndc.x) >= 1.0 || abs(ndc.y) >= 1.0) {
            break;
        }
        let suv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        let sd = textureLoad(gbuf_depth, vec2<i32>(suv * size), 0);
        let behind = length(s - eye) - length(world_at(suv, sd) - eye);
        // Behind a surface, and close enough behind it to have gone through
        // its face rather than passed at the back of it.
        if (behind > 0.0 && behind < max(0.5, (t - t_prev) * 2.0)) {
            t_hit = t;
            step_len = t - t_prev;
            break;
        }
        t_prev = t;
    }
    if (t_hit < 0.0) {
        return vec4<f32>(base, coc);
    }
    // Close in on the crossing.
    var lo = t_prev;
    var hi = t_hit;
    var hit_uv = uv;
    var gap = 0.0;
    for (var i = 0; i < 6; i = i + 1) {
        let t = (lo + hi) * 0.5;
        let s = origin + r * t;
        let c = g.view_proj * vec4<f32>(s, 1.0);
        let ndc = c.xy / max(c.w, 1e-3);
        hit_uv = clamp(vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5), vec2<f32>(0.0), vec2<f32>(0.9999));
        let sd = textureLoad(gbuf_depth, vec2<i32>(hit_uv * size), 0);
        gap = length(s - eye) - length(world_at(hit_uv, sd) - eye);
        if (gap > 0.0) {
            hi = t;
        } else {
            lo = t;
        }
    }
    let t_ray = (lo + hi) * 0.5;
    // A crossing that never closes is the edge of something in front, not a hit.
    let closed = 1.0 - smoothstep(0.12, 0.3, abs(gap) - step_len * 0.1);
    // The back of a surface reflects nothing we can see.
    let hit_n = textureLoad(gbuf_normal, vec2<i32>(hit_uv * size), 0).xyz;
    let front = smoothstep(0.0, 0.15, -dot(normalize(hit_n + vec3<f32>(1e-5)), r));
    let border = min(min(hit_uv.x, 1.0 - hit_uv.x), min(hit_uv.y, 1.0 - hit_uv.y));
    let reach = 1.0 - smoothstep(0.8, 1.0, t_ray / SSR_REACH);
    let conf = gloss * facing * closed * front * reach * smoothstep(0.0, 0.07, border);
    if (conf <= 0.001) {
        return vec4<f32>(base, coc);
    }

    // The reflected lobe widens with roughness and with how far the ray went;
    // read the blur pyramid at the width it covers on screen. The 2.5 stands
    // in for how far the lobe stretches at the grazing angles floors are seen at.
    let alpha = rough * rough;
    let radius = 2.5 * alpha * t_ray / (dist + t_ray) * g.ambient_ground.w;
    let lod = log2(max(radius, 1.0));
    let levels = f32(textureNumLevels(scene_mips));
    let sharp = textureSampleLevel(scene_tex, ao_sampler, hit_uv, 0.0).rgb;
    let soft_uv = clamp(hit_uv, vec2<f32>(0.01), vec2<f32>(0.99));
    let soft = textureSampleLevel(scene_mips, ao_sampler, soft_uv, clamp(lod - 1.0, 0.0, levels - 1.0)).rgb;
    let hit = expand_scene(mix(sharp, soft, clamp(lod, 0.0, 1.0)));

    // Swap the ambient the scene pass reflected here for what the ray found.
    let ambient = mix(g.ambient_ground.rgb * 1.3, g.ambient_sky.rgb, smoothstep(-0.55, 0.65, r.y)) * g.params.x;
    // Held to 0.7, and a reflection darker than the ambient takes away only a
    // third of the difference: at full strength varnish reads as wet, and
    // dark hits cut streaks into screens.
    let weight = env_brdf(vec3<f32>(0.04), rough, no_v) * conf * 0.7;
    let swap = hit - ambient * 0.85;
    let colour = max(expand_scene(base) + max(swap, swap * 0.3) * weight, vec3<f32>(0.0));
    return vec4<f32>(resolve_safe(colour), coc);
}

@fragment
fn fs_sky(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * g.screen.zw;
    let y = 1.0 - uv.y;
    let base = mix(vec3<f32>(0.006, 0.006, 0.008), vec3<f32>(0.022, 0.019, 0.020), smoothstep(0.0, 1.0, y));
    let dd = (uv - vec2<f32>(0.52, 0.42)) * vec2<f32>(g.params.w, 1.0);
    let glow = exp(-dot(dd, dd) * 5.0);
    // A faint warm glow behind the house, echoing the room's lamps.
    let tint = mix(vec3<f32>(0.050, 0.032, 0.020), g.ambient_ground.rgb * 0.35, 0.5);
    return vec4<f32>(resolve_safe(base + tint * glow), 1.0);
}
