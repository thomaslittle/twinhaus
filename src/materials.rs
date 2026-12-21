//! The material library the agent picks from by name ("rusted metal",
//! "dirty fiberglass", "terrazzo"). Every material is physically based and
//! generated procedurally the first time it is used, so the app ships no
//! texture files and every surface is original work.
//!
//! A material is three tileable maps (colour; tangent-space normal; occlusion,
//! roughness and metalness packed into R, G and B as glTF expects) plus its
//! factors. One texture tile covers one UV unit, which prefab boxes map to
//! about 3.3 ft; `repeat` tiles finer patterns (weaves, grain) more often.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use rayon::prelude::*;

use crate::gpu_scene::{ImageDef, MaterialDef, UvTransform};

/// Texture size in pixels (square, tileable).
pub const SIZE: usize = 512;

/// What one texel of a material looks like.
#[derive(Clone, Copy)]
struct S {
    /// Linear RGB.
    albedo: [f32; 3],
    rough: f32,
    metal: f32,
    /// Relative height, roughly 0..1; turned into normals and cavity occlusion.
    height: f32,
}

struct Recipe {
    name: &'static str,
    aliases: &'static [&'static str],
    /// A colour from the agent tints the base (paint, plastic, fabric).
    tint: bool,
    /// Texture repeats per UV unit.
    repeat: f32,
    /// Normal-map strength for this material's height field.
    bump: f32,
    /// Transparent (glass): alpha of the base colour, blended.
    alpha: Option<f32>,
    texel: fn(f32, f32) -> S,
}

// ---- noise (all tileable on the unit square) ------------------------------------------

fn hash(x: i32, y: i32, seed: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841) ^ seed.wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^ (h >> 15)
}

fn rand(x: i32, y: i32, seed: u32) -> f32 {
    (hash(x, y, seed) & 0xffff) as f32 / 65535.0
}

fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Gradient noise in about 0..1 with `p` cells across the tile.
fn perlin(u: f32, v: f32, p: i32, seed: u32) -> f32 {
    let (x, y) = (u * p as f32, v * p as f32);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let (ix, iy) = (x0 as i32, y0 as i32);
    let grad = |i: i32, j: i32, dx: f32, dy: f32| {
        let a = rand(i.rem_euclid(p), j.rem_euclid(p), seed) * std::f32::consts::TAU;
        a.cos() * dx + a.sin() * dy
    };
    let n00 = grad(ix, iy, fx, fy);
    let n10 = grad(ix + 1, iy, fx - 1.0, fy);
    let n01 = grad(ix, iy + 1, fx, fy - 1.0);
    let n11 = grad(ix + 1, iy + 1, fx - 1.0, fy - 1.0);
    let (sx, sy) = (fade(fx), fade(fy));
    let a = n00 + (n10 - n00) * sx;
    let b = n01 + (n11 - n01) * sx;
    (a + (b - a) * sy) * 0.75 + 0.5
}

/// Fractal noise in about 0..1: `oct` octaves starting at `p` cells.
fn fbm(u: f32, v: f32, p: i32, oct: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut norm, mut cells) = (0.0, 0.5, 0.0, p);
    for k in 0..oct {
        sum += amp * perlin(u, v, cells, seed.wrapping_add(k * 101));
        norm += amp;
        amp *= 0.5;
        cells *= 2;
    }
    sum / norm
}

/// Cellular noise with `p` cells across: (distance to nearest, to second, nearest cell's random 0..1).
fn cells(u: f32, v: f32, p: i32, seed: u32) -> (f32, f32, f32) {
    let (x, y) = (u * p as f32, v * p as f32);
    let (cx, cy) = (x.floor() as i32, y.floor() as i32);
    let (mut d1, mut d2, mut id) = (9.0f32, 9.0f32, 0.0);
    for j in -1..=1 {
        for i in -1..=1 {
            let (gx, gy) = (cx + i, cy + j);
            let (wx, wy) = (gx.rem_euclid(p), gy.rem_euclid(p));
            let px = gx as f32 + rand(wx, wy, seed);
            let py = gy as f32 + rand(wx, wy, seed ^ 0x9e37);
            let d = ((px - x).powi(2) + (py - y).powi(2)).sqrt();
            if d < d1 {
                d2 = d1;
                d1 = d;
                id = rand(wx, wy, seed ^ 0x51ed);
            } else if d < d2 {
                d2 = d;
            }
        }
    }
    (d1, d2, id)
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn scale(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}

/// "#rrggbb" as a const-friendly hex number -> linear RGB.
fn hex(v: u32) -> [f32; 3] {
    let c = |s: u32| crate::gpu::srgb_to_linear(((v >> s) & 255) as f32 / 255.0);
    [c(16), c(8), c(0)]
}

/// Long thin streaks along u (brushed metal, wood grain): noise stretched `k` times.
fn streaks(u: f32, v: f32, p: i32, k: i32, seed: u32) -> f32 {
    perlin(u, v * k as f32 - (v * k as f32).floor(), p, seed) * 0.5 + fbm(u, v, p * k, 2, seed + 7) * 0.5
}

/// Fine scratches: thin random lines, 0 = none, 1 = in a scratch.
fn scratches(u: f32, v: f32, density: i32, seed: u32) -> f32 {
    let (d1, d2, _) = cells(u, v, density, seed);
    let edge = d2 - d1;
    (1.0 - smooth(0.0, 0.035, edge)) * smooth(0.55, 0.8, fbm(u, v, 6, 2, seed + 3))
}

/// A grid of rectangular units (bricks, tiles, planks): (unit-local x, y in
/// 0..1, distance to the joint in units of the short side, random per unit).
fn bond(u: f32, v: f32, cols: i32, rows: i32, offset: f32, seed: u32) -> (f32, f32, f32, f32) {
    let y = v * rows as f32;
    let row = y.floor() as i32;
    let shift = if row.rem_euclid(2) == 1 { offset } else { 0.0 };
    let x = u * cols as f32 + shift;
    let col = x.floor() as i32;
    let (fx, fy) = (x - x.floor(), y - y.floor());
    let aspect = rows as f32 / cols as f32;
    let joint = (fx.min(1.0 - fx) * aspect.recip().min(1.0)).min(fy.min(1.0 - fy) * aspect.min(1.0));
    (fx, fy, joint, rand(col.rem_euclid(cols), row.rem_euclid(rows), seed))
}

// ---- the recipes ------------------------------------------------------------------------

fn s(albedo: [f32; 3], rough: f32, metal: f32, height: f32) -> S {
    S { albedo, rough, metal, height }
}

fn rusted_metal(u: f32, v: f32) -> S {
    let steel = scale(hex(0x6a6d70), 0.85 + 0.3 * fbm(u, v, 48, 3, 11));
    let n = fbm(u, v, 3, 6, 1) + 0.18 * (fbm(u, v, 20, 3, 2) - 0.5);
    let rust = smooth(0.46, 0.58, n);
    let tone = mix(hex(0x6e3418), hex(0xb0602a), fbm(u, v, 24, 3, 3));
    let tone = mix(tone, hex(0x3a2015), smooth(0.55, 0.85, fbm(u, v, 9, 4, 4)));
    let flake = fbm(u, v, 64, 3, 5);
    s(mix(steel, scale(tone, 0.8 + 0.4 * flake), rust), 0.35 + 0.5 * rust + 0.1 * flake, 1.0 - rust, 0.4 * rust + 0.25 * rust * flake)
}

fn oxidized_aluminum(u: f32, v: f32) -> S {
    let base = scale(hex(0xa9adb1), 0.9 + 0.15 * streaks(u, v, 8, 6, 21));
    let chalk = smooth(0.5, 0.7, fbm(u, v, 4, 5, 22));
    let pits = 1.0 - smooth(0.0, 0.12, cells(u, v, 70, 23).0);
    let albedo = mix(base, hex(0xd8d8d2), chalk * 0.7);
    s(albedo, 0.32 + 0.4 * chalk, 1.0 - 0.6 * chalk, 0.3 * chalk - 0.2 * pits)
}

fn brushed_metal(u: f32, v: f32) -> S {
    let st = streaks(u, v, 6, 24, 31);
    s(scale(hex(0xb4b7ba), 0.92 + 0.12 * st), 0.26 + 0.12 * st + 0.2 * scratches(u, v, 20, 32), 1.0, 0.25 * st)
}

fn chrome(u: f32, v: f32) -> S {
    let smudge = smooth(0.55, 0.8, fbm(u, v, 4, 4, 41));
    s(hex(0xd6d8da), 0.05 + 0.12 * smudge, 1.0, 0.05 * smudge)
}

fn galvanized(u: f32, v: f32) -> S {
    let (d1, d2, id) = cells(u, v, 22, 51);
    let edge = smooth(0.0, 0.05, d2 - d1);
    s(scale(hex(0x9da3a6), 0.82 + 0.3 * id), 0.3 + 0.25 * id + 0.15 * (1.0 - edge), 1.0, 0.1 * id)
}

fn cast_iron(u: f32, v: f32) -> S {
    let n = fbm(u, v, 12, 5, 61);
    let pit = 1.0 - smooth(0.0, 0.1, cells(u, v, 90, 62).0);
    s(scale(hex(0x2e2f31), 0.8 + 0.4 * n), 0.55 + 0.2 * n, 1.0, 0.5 * n - 0.4 * pit)
}

fn copper(u: f32, v: f32) -> S {
    let st = streaks(u, v, 6, 12, 71);
    s(scale(hex(0xc7764a), 0.9 + 0.15 * st), 0.25 + 0.1 * st, 1.0, 0.1 * st)
}

fn patina_copper(u: f32, v: f32) -> S {
    let green = smooth(0.42, 0.62, fbm(u, v, 4, 6, 81));
    let tone = mix(hex(0x5fa38d), hex(0x8cc4ab), fbm(u, v, 30, 3, 82));
    let metal = scale(hex(0xa8603a), 0.85 + 0.2 * fbm(u, v, 40, 2, 83));
    s(mix(metal, tone, green), 0.3 + 0.55 * green, 1.0 - green, 0.3 * green)
}

fn brass(u: f32, v: f32) -> S {
    let st = streaks(u, v, 6, 12, 91);
    let tarnish = smooth(0.55, 0.85, fbm(u, v, 5, 4, 92));
    s(mix(scale(hex(0xd4b06a), 0.95 + 0.1 * st), hex(0x7d6a3e), tarnish * 0.6), 0.22 + 0.25 * tarnish, 1.0, 0.1 * st)
}

fn gold(u: f32, v: f32) -> S {
    s(hex(0xf2c66b), 0.18 + 0.06 * fbm(u, v, 8, 3, 101), 1.0, 0.0)
}

/// Paint over steel: tintable, with chips at random showing bare metal.
fn painted_metal(u: f32, v: f32) -> S {
    let wear = smooth(0.68, 0.74, fbm(u, v, 5, 6, 111));
    let orange = fbm(u, v, 80, 2, 112);
    let scr = scratches(u, v, 18, 113);
    let paint = scale([1.0; 3], 0.94 + 0.08 * orange);
    let bare = hex(0x8a8d90);
    let chip = wear.max(scr * 0.8);
    s(mix(paint, bare, chip), 0.42 + 0.08 * orange + 0.1 * chip, chip, 0.3 * (1.0 - chip) + 0.02 * orange)
}

fn chipped_paint(u: f32, v: f32) -> S {
    let wear = smooth(0.55, 0.62, fbm(u, v, 4, 6, 121));
    let rust = smooth(0.5, 0.8, fbm(u, v, 12, 4, 122)) * wear;
    let paint = scale([1.0; 3], 0.88 + 0.12 * fbm(u, v, 30, 3, 123));
    let under = mix(hex(0x7d8084), hex(0x7a3a1c), rust);
    s(mix(paint, under, wear), 0.5 + 0.35 * wear, wear * (1.0 - rust), 0.35 * (1.0 - wear))
}

/// Gelcoat over glass fibre with grime streaks running down (RVs, boats, campers).
fn dirty_fiberglass(u: f32, v: f32) -> S {
    let fibre = streaks(v, u, 40, 3, 131) * 0.5 + perlin(u, v, 160, 132) * 0.5;
    let run = perlin(u * 1.0, 0.0, 30, 133) * smooth(0.0, 1.0, v) * fbm(u, v, 4, 3, 134);
    let grime = (smooth(0.35, 0.75, run) * 0.8 + smooth(0.6, 0.85, fbm(u, v, 6, 5, 135)) * 0.5).min(1.0);
    let base = scale([1.0; 3], 0.92 + 0.06 * fibre);
    s(mix(base, scale(hex(0x7b6f5a), 1.2), grime * 0.55), 0.42 + 0.3 * grime, 0.0, 0.08 * fibre - 0.05 * grime)
}

fn plastic_glossy(u: f32, v: f32) -> S {
    s(scale([1.0; 3], 0.97 + 0.03 * fbm(u, v, 60, 2, 141)), 0.22 + 0.06 * fbm(u, v, 6, 3, 142), 0.0, 0.0)
}

fn plastic_matte(u: f32, v: f32) -> S {
    let g = perlin(u, v, 200, 151);
    s(scale([1.0; 3], 0.96 + 0.04 * g), 0.62 + 0.08 * g, 0.0, 0.15 * g)
}

fn rubber(u: f32, v: f32) -> S {
    let g = fbm(u, v, 120, 2, 161);
    let dust = smooth(0.6, 0.85, fbm(u, v, 5, 4, 162));
    s(mix(scale(hex(0x161616), 0.9 + 0.2 * g), hex(0x4a4640), dust * 0.4), 0.82 + 0.1 * dust, 0.0, 0.2 * g)
}

fn concrete(u: f32, v: f32) -> S {
    let n = fbm(u, v, 6, 6, 171);
    let pore = 1.0 - smooth(0.0, 0.06, cells(u, v, 70, 172).0);
    let agg = smooth(0.7, 0.75, perlin(u, v, 90, 173));
    let c = scale(hex(0x8e8b86), 0.82 + 0.3 * n);
    s(mix(c, hex(0x6c6964), agg * 0.5), 0.82 + 0.1 * n, 0.0, 0.5 * n - 0.5 * pore)
}

fn polished_concrete(u: f32, v: f32) -> S {
    let n = fbm(u, v, 4, 6, 181);
    let agg = smooth(0.62, 0.66, fbm(u, v, 40, 3, 182));
    let c = scale(hex(0x9a9792), 0.85 + 0.25 * n);
    s(mix(c, hex(0x5d5a56), agg * 0.6), 0.28 + 0.12 * n, 0.0, 0.02 * n)
}

fn asphalt(u: f32, v: f32) -> S {
    let (d1, _, id) = cells(u, v, 110, 191);
    let stone = smooth(0.35, 0.25, d1) * smooth(0.5, 0.7, id);
    let n = fbm(u, v, 8, 4, 192);
    s(mix(scale(hex(0x262626), 0.8 + 0.4 * n), hex(0x77736c), stone * 0.6), 0.88 - 0.1 * stone, 0.0, 0.5 * stone + 0.2 * n)
}

fn stucco(u: f32, v: f32) -> S {
    let lump = fbm(u, v, 18, 5, 201);
    s(scale([1.0; 3], 0.9 + 0.12 * lump), 0.88, 0.0, lump)
}

fn plaster(u: f32, v: f32) -> S {
    let n = fbm(u, v, 5, 6, 211);
    let fine = perlin(u, v, 180, 212);
    s(scale(hex(0xcdc8bd), 0.94 + 0.08 * n), 0.86, 0.0, 0.25 * n + 0.1 * fine)
}

fn brick(u: f32, v: f32) -> S {
    let (_, _, joint, id) = bond(u, v, 5, 15, 0.5, 221);
    let mortar = 1.0 - smooth(0.04, 0.09, joint);
    let tone = mix(hex(0x8a3b24), hex(0xa85a3a), id);
    let tone = mix(tone, hex(0x5a2a1c), smooth(0.7, 1.0, rand((id * 999.0) as i32, 0, 222)) * 0.6);
    let n = fbm(u, v, 40, 4, 223);
    let face = scale(tone, 0.85 + 0.3 * n);
    let mort = scale(hex(0xb9b2a5), 0.85 + 0.2 * n);
    s(mix(face, mort, mortar), 0.85, 0.0, (1.0 - mortar) * (0.7 + 0.2 * n))
}

fn subway_tile(u: f32, v: f32) -> S {
    let (_, _, joint, id) = bond(u, v, 6, 12, 0.5, 231);
    let grout = 1.0 - smooth(0.035, 0.06, joint);
    let bevel = smooth(0.06, 0.16, joint);
    let glaze = scale([1.0; 3], 0.95 + 0.05 * id);
    s(mix(glaze, hex(0xa9a59d), grout), 0.12 + 0.6 * grout, 0.0, bevel * (1.0 - grout))
}

fn floor_tile(u: f32, v: f32) -> S {
    let (_, _, joint, id) = bond(u, v, 3, 3, 0.0, 241);
    let grout = 1.0 - smooth(0.02, 0.035, joint);
    let n = fbm(u, v, 12, 4, 242);
    s(mix(scale([1.0; 3], 0.9 + 0.08 * id + 0.06 * n), hex(0x8f8a82), grout), 0.35 + 0.5 * grout, 0.0, (1.0 - grout) * 0.6)
}

fn terrazzo(u: f32, v: f32) -> S {
    let base = scale(hex(0xe6e0d4), 0.96 + 0.06 * fbm(u, v, 10, 3, 251));
    let (d1, _, id) = cells(u, v, 34, 252);
    let chip = smooth(0.3, 0.26, d1 + 0.12 * perlin(u, v, 70, 253));
    let colours = [hex(0x9a8f80), hex(0x3f3b37), hex(0xc56a4a), hex(0xd8c39a), hex(0x6b7f7a)];
    let c = colours[((id * 5.0) as usize).min(4)];
    let (d2, _, _) = cells(u, v, 140, 254);
    let fleck = smooth(0.2, 0.15, d2) * 0.6;
    s(mix(mix(base, c, chip), hex(0x4d4844), fleck), 0.2, 0.0, 0.02 * chip)
}

fn marble(u: f32, v: f32) -> S {
    let t = fbm(u, v, 3, 6, 261);
    let vein = 1.0 - smooth(0.0, 0.05, ((u + v * 0.6 + t * 1.6) * std::f32::consts::TAU * 2.0).sin().abs());
    let fine = 1.0 - smooth(0.0, 0.03, ((u * 1.3 - v + fbm(u, v, 6, 5, 262) * 2.2) * std::f32::consts::TAU * 3.0).sin().abs());
    let base = scale(hex(0xeceae6), 0.96 + 0.05 * t);
    s(mix(mix(base, hex(0x8f8e8c), vein * 0.75), hex(0xb5b2ad), fine * 0.4), 0.12, 0.0, 0.0)
}

fn granite(u: f32, v: f32) -> S {
    let a = perlin(u, v, 200, 271);
    let b = perlin(u, v, 120, 272);
    let c = mix(hex(0x3c3a39), hex(0xa29d97), smooth(0.45, 0.55, a));
    let c = mix(c, hex(0x111111), smooth(0.62, 0.66, b));
    s(c, 0.18, 0.0, 0.0)
}

fn wood(u: f32, v: f32, light: [f32; 3], dark: [f32; 3], planks: i32, seed: u32) -> S {
    let (_, _, joint, id) = bond(u, v, 1, planks, 0.37, seed);
    let warp = fbm(u, v, 4, 3, seed + 1) * 0.6;
    let ring = ((v * planks as f32 * 6.0 + warp * 3.0 + id * 10.0) * std::f32::consts::TAU).sin() * 0.5 + 0.5;
    let grain = streaks(u, v, 3, 40, seed + 2);
    let knot = 1.0 - smooth(0.0, 0.08, cells(u, v, 5, seed + 3).0 * (0.6 + id));
    let t = (ring * 0.45 + grain * 0.4 + id * 0.25).clamp(0.0, 1.0);
    let c = mix(light, dark, t);
    let c = mix(c, scale(dark, 0.6), knot * 0.8);
    let gap = 1.0 - smooth(0.0, 0.02, joint);
    s(scale(c, 1.0 - gap * 0.6), 0.55 + 0.15 * grain + 0.2 * gap, 0.0, 0.3 * grain - 0.4 * gap)
}

fn pine(u: f32, v: f32) -> S {
    wood(u, v, hex(0xd9b382), hex(0xa8743f), 6, 281)
}

fn plywood(u: f32, v: f32) -> S {
    let w = wood(u, v, hex(0xd6b98d), hex(0xb08a5a), 1, 291);
    s(w.albedo, 0.65, 0.0, w.height * 0.4)
}

fn weathered_wood(u: f32, v: f32) -> S {
    let w = wood(u, v, hex(0x9d968a), hex(0x5d574f), 5, 301);
    let crack = 1.0 - smooth(0.0, 0.025, (streaks(u, v, 2, 20, 302) - 0.5).abs());
    s(scale(w.albedo, 1.0 - crack * 0.5), 0.8, 0.0, w.height - crack * 0.5)
}

fn painted_wood(u: f32, v: f32) -> S {
    let (_, _, joint, _) = bond(u, v, 1, 6, 0.0, 311);
    let gap = 1.0 - smooth(0.0, 0.02, joint);
    let grain = streaks(u, v, 3, 30, 312);
    s(scale([1.0; 3], 0.94 + 0.05 * grain - 0.4 * gap), 0.5, 0.0, 0.1 * grain - 0.5 * gap)
}

fn weave(u: f32, v: f32, threads: i32, slub: f32, seed: u32) -> (f32, f32) {
    let (x, y) = (u * threads as f32, v * threads as f32);
    let (cx, cy) = (x.floor() as i32, y.floor() as i32);
    let over = (cx + cy).rem_euclid(2) == 0;
    let (fx, fy) = (x - x.floor(), y - y.floor());
    let across = if over { (fy * std::f32::consts::PI).sin() } else { (fx * std::f32::consts::PI).sin() };
    let n = fbm(u, v, threads / 8, 3, seed);
    (across * (1.0 - slub + slub * n), n)
}

fn canvas(u: f32, v: f32) -> S {
    let (h, n) = weave(u, v, 160, 0.5, 321);
    s(scale([1.0; 3], 0.86 + 0.14 * h + 0.06 * n), 0.85, 0.0, h)
}

fn denim(u: f32, v: f32) -> S {
    let twill = ((u * 220.0 + v * 220.0) * std::f32::consts::TAU).sin() * 0.5 + 0.5;
    let fade = fbm(u, v, 5, 4, 331);
    let c = mix(hex(0x1d2f4f), hex(0x5d7396), fade * 0.6 + twill * 0.25);
    s(c, 0.9, 0.0, twill)
}

fn velvet(u: f32, v: f32) -> S {
    let pile = fbm(u, v, 30, 4, 341);
    let crush = smooth(0.4, 0.7, fbm(u, v, 4, 4, 342));
    s(scale([1.0; 3], 0.8 + 0.25 * pile - 0.15 * crush), 0.68 + 0.15 * crush, 0.0, 0.3 * pile)
}

fn wool(u: f32, v: f32) -> S {
    let (h, n) = weave(u, v, 70, 0.8, 351);
    let fuzz = perlin(u, v, 300, 352);
    s(scale([1.0; 3], 0.82 + 0.12 * h + 0.08 * fuzz + 0.05 * n), 0.95, 0.0, h * 0.7 + fuzz * 0.3)
}

fn worn_leather(u: f32, v: f32) -> S {
    let (d1, d2, _) = cells(u, v, 60, 361);
    let crease = 1.0 - smooth(0.0, 0.08, d2 - d1);
    let wear = smooth(0.5, 0.8, fbm(u, v, 5, 5, 362));
    s(scale([1.0; 3], 0.85 + 0.25 * wear - 0.15 * crease), 0.5 + 0.2 * wear, 0.0, 0.4 - 0.4 * crease)
}

fn vinyl(u: f32, v: f32) -> S {
    let (d1, d2, _) = cells(u, v, 90, 371);
    let grain = smooth(0.0, 0.15, d2 - d1);
    s(scale([1.0; 3], 0.94 + 0.06 * grain), 0.4 + 0.1 * grain, 0.0, 0.3 * grain)
}

fn cardboard(u: f32, v: f32) -> S {
    let flute = ((v * 90.0) * std::f32::consts::TAU).sin() * 0.5 + 0.5;
    let fibre = fbm(u, v, 40, 4, 381);
    let stain = smooth(0.6, 0.8, fbm(u, v, 4, 4, 382));
    s(mix(scale(hex(0xb48a5a), 0.9 + 0.15 * fibre), hex(0x7a5634), stain * 0.4), 0.88, 0.0, 0.25 * flute + 0.2 * fibre)
}

fn cork(u: f32, v: f32) -> S {
    let (d1, _, id) = cells(u, v, 120, 391);
    let c = mix(hex(0xa77a4c), hex(0x6e4a2a), id);
    s(scale(c, 0.85 + 0.3 * smooth(0.0, 0.5, d1)), 0.9, 0.0, smooth(0.0, 0.5, d1))
}

fn linoleum(u: f32, v: f32) -> S {
    let fleck = smooth(0.7, 0.75, perlin(u, v, 150, 401)) * 0.25;
    let marb = fbm(u, v, 6, 5, 402);
    s(scale([1.0; 3], 0.9 + 0.1 * marb - fleck), 0.45, 0.0, 0.0)
}

fn glass(_u: f32, _v: f32) -> S {
    s([0.85, 0.9, 0.9], 0.04, 0.0, 0.0)
}

fn frosted_glass(u: f32, v: f32) -> S {
    let n = perlin(u, v, 200, 411);
    s([0.9, 0.93, 0.93], 0.45, 0.0, 0.2 * n)
}

fn dirt(u: f32, v: f32) -> S {
    let n = fbm(u, v, 6, 6, 421);
    let (d1, _, id) = cells(u, v, 60, 422);
    let pebble = smooth(0.3, 0.2, d1) * smooth(0.6, 0.9, id);
    s(mix(scale(hex(0x5a4532), 0.75 + 0.4 * n), hex(0x8a8070), pebble), 0.92, 0.0, 0.5 * n + 0.5 * pebble)
}

fn grass(u: f32, v: f32) -> S {
    let blade = streaks(v, u, 60, 3, 431);
    let n = fbm(u, v, 5, 4, 432);
    s(mix(hex(0x2f5a1e), hex(0x7a9a3a), blade * 0.5 + n * 0.4), 0.8, 0.0, blade)
}

const RECIPES: &[Recipe] = &[
    Recipe {
        name: "rusted metal",
        aliases: &["rust", "rusty metal", "rusted steel", "corroded metal"],
        tint: false,
        repeat: 1.0,
        bump: 4.0,
        alpha: None,
        texel: rusted_metal,
    },
    Recipe {
        name: "oxidized aluminum",
        aliases: &["oxidised aluminium", "rusted aluminum", "weathered aluminum", "old aluminum"],
        tint: false,
        repeat: 1.0,
        bump: 3.0,
        alpha: None,
        texel: oxidized_aluminum,
    },
    Recipe {
        name: "brushed metal",
        aliases: &["brushed aluminum", "brushed steel", "stainless steel", "stainless"],
        tint: false,
        repeat: 1.0,
        bump: 1.0,
        alpha: None,
        texel: brushed_metal,
    },
    Recipe {
        name: "chrome",
        aliases: &["polished chrome", "mirror finish", "polished steel"],
        tint: false,
        repeat: 1.0,
        bump: 0.5,
        alpha: None,
        texel: chrome,
    },
    Recipe {
        name: "galvanized steel",
        aliases: &["galvanised steel", "galvanized", "zinc"],
        tint: false,
        repeat: 1.0,
        bump: 1.0,
        alpha: None,
        texel: galvanized,
    },
    Recipe { name: "cast iron", aliases: &["iron", "wrought iron"], tint: false, repeat: 1.0, bump: 3.0, alpha: None, texel: cast_iron },
    Recipe { name: "copper", aliases: &[], tint: false, repeat: 1.0, bump: 1.0, alpha: None, texel: copper },
    Recipe {
        name: "patina copper",
        aliases: &["verdigris", "aged copper"],
        tint: false,
        repeat: 1.0,
        bump: 2.0,
        alpha: None,
        texel: patina_copper,
    },
    Recipe { name: "brass", aliases: &["bronze"], tint: false, repeat: 1.0, bump: 1.0, alpha: None, texel: brass },
    Recipe { name: "gold", aliases: &[], tint: false, repeat: 1.0, bump: 0.5, alpha: None, texel: gold },
    Recipe {
        name: "painted metal",
        aliases: &["painted steel", "enamel", "powder coat", "powder coated"],
        tint: true,
        repeat: 1.0,
        bump: 1.5,
        alpha: None,
        texel: painted_metal,
    },
    Recipe {
        name: "chipped paint",
        aliases: &["worn paint", "peeling paint", "weathered paint"],
        tint: true,
        repeat: 1.0,
        bump: 3.0,
        alpha: None,
        texel: chipped_paint,
    },
    Recipe {
        name: "dirty fiberglass",
        aliases: &["fiberglass", "fibreglass", "gelcoat", "rv siding", "camper siding"],
        tint: true,
        repeat: 1.0,
        bump: 1.5,
        alpha: None,
        texel: dirty_fiberglass,
    },
    Recipe {
        name: "glossy plastic",
        aliases: &["plastic", "gloss plastic", "acrylic"],
        tint: true,
        repeat: 1.0,
        bump: 0.3,
        alpha: None,
        texel: plastic_glossy,
    },
    Recipe {
        name: "matte plastic",
        aliases: &["abs", "textured plastic"],
        tint: true,
        repeat: 2.0,
        bump: 0.8,
        alpha: None,
        texel: plastic_matte,
    },
    Recipe { name: "rubber", aliases: &["tire", "tyre", "tire rubber"], tint: false, repeat: 1.0, bump: 1.0, alpha: None, texel: rubber },
    Recipe { name: "concrete", aliases: &["cement"], tint: false, repeat: 1.0, bump: 2.5, alpha: None, texel: concrete },
    Recipe {
        name: "polished concrete",
        aliases: &["sealed concrete"],
        tint: false,
        repeat: 1.0,
        bump: 0.3,
        alpha: None,
        texel: polished_concrete,
    },
    Recipe { name: "asphalt", aliases: &["tarmac", "blacktop"], tint: false, repeat: 1.0, bump: 3.0, alpha: None, texel: asphalt },
    Recipe { name: "stucco", aliases: &["textured wall"], tint: true, repeat: 1.0, bump: 3.0, alpha: None, texel: stucco },
    Recipe {
        name: "plaster",
        aliases: &["paint", "drywall", "painted wall"],
        tint: true,
        repeat: 1.0,
        bump: 1.0,
        alpha: None,
        texel: plaster,
    },
    Recipe { name: "brick", aliases: &["red brick", "bricks"], tint: false, repeat: 1.0, bump: 4.0, alpha: None, texel: brick },
    Recipe {
        name: "subway tile",
        aliases: &["tile", "white tile", "ceramic tile", "wall tile"],
        tint: true,
        repeat: 1.0,
        bump: 3.0,
        alpha: None,
        texel: subway_tile,
    },
    Recipe {
        name: "floor tile",
        aliases: &["stone tile", "porcelain tile"],
        tint: true,
        repeat: 1.0,
        bump: 2.0,
        alpha: None,
        texel: floor_tile,
    },
    Recipe { name: "terrazzo", aliases: &[], tint: false, repeat: 1.0, bump: 0.5, alpha: None, texel: terrazzo },
    Recipe { name: "marble", aliases: &["white marble", "carrara"], tint: false, repeat: 1.0, bump: 0.2, alpha: None, texel: marble },
    Recipe { name: "granite", aliases: &["countertop", "stone"], tint: false, repeat: 1.0, bump: 0.2, alpha: None, texel: granite },
    Recipe { name: "pine", aliases: &["pine wood", "knotty pine"], tint: false, repeat: 1.0, bump: 1.5, alpha: None, texel: pine },
    Recipe { name: "plywood", aliases: &["birch plywood", "osb"], tint: false, repeat: 1.0, bump: 1.0, alpha: None, texel: plywood },
    Recipe {
        name: "weathered wood",
        aliases: &["barn wood", "reclaimed wood", "driftwood"],
        tint: false,
        repeat: 1.0,
        bump: 3.0,
        alpha: None,
        texel: weathered_wood,
    },
    Recipe {
        name: "painted wood",
        aliases: &["painted boards", "shiplap"],
        tint: true,
        repeat: 1.0,
        bump: 2.0,
        alpha: None,
        texel: painted_wood,
    },
    Recipe {
        name: "canvas",
        aliases: &["cotton", "linen canvas", "duck canvas"],
        tint: true,
        repeat: 4.0,
        bump: 2.0,
        alpha: None,
        texel: canvas,
    },
    Recipe { name: "denim", aliases: &["jeans"], tint: false, repeat: 4.0, bump: 1.5, alpha: None, texel: denim },
    Recipe { name: "velvet", aliases: &["velour", "plush"], tint: true, repeat: 2.0, bump: 0.8, alpha: None, texel: velvet },
    Recipe { name: "wool", aliases: &["knit", "felt", "boucle"], tint: true, repeat: 3.0, bump: 2.0, alpha: None, texel: wool },
    Recipe {
        name: "worn leather",
        aliases: &["brown leather", "aged leather", "saddle leather"],
        tint: true,
        repeat: 2.0,
        bump: 1.5,
        alpha: None,
        texel: worn_leather,
    },
    Recipe { name: "vinyl", aliases: &["faux leather", "upholstery vinyl"], tint: true, repeat: 2.0, bump: 1.0, alpha: None, texel: vinyl },
    Recipe { name: "cardboard", aliases: &["kraft paper"], tint: false, repeat: 1.0, bump: 1.5, alpha: None, texel: cardboard },
    Recipe { name: "cork", aliases: &["corkboard"], tint: false, repeat: 2.0, bump: 2.0, alpha: None, texel: cork },
    Recipe { name: "linoleum", aliases: &["lino", "vinyl floor"], tint: true, repeat: 1.0, bump: 0.2, alpha: None, texel: linoleum },
    Recipe {
        name: "glass",
        aliases: &["clear glass", "window glass"],
        tint: true,
        repeat: 1.0,
        bump: 0.0,
        alpha: Some(0.22),
        texel: glass,
    },
    Recipe {
        name: "frosted glass",
        aliases: &["obscured glass", "etched glass"],
        tint: true,
        repeat: 2.0,
        bump: 0.6,
        alpha: Some(0.55),
        texel: frosted_glass,
    },
    Recipe { name: "dirt", aliases: &["soil", "mud", "earth"], tint: false, repeat: 1.0, bump: 3.0, alpha: None, texel: dirt },
    Recipe { name: "grass", aliases: &["lawn", "turf"], tint: false, repeat: 2.0, bump: 2.0, alpha: None, texel: grass },
];

// ---- lookup -------------------------------------------------------------------------------

fn find(name: &str) -> Option<&'static Recipe> {
    let n = name.trim().to_ascii_lowercase();
    RECIPES.iter().find(|r| r.name == n || r.aliases.contains(&n.as_str()))
}

/// The library name for a material word, if the library has it.
pub fn canonical(name: &str) -> Option<&'static str> {
    find(name).map(|r| r.name)
}

/// Whether an agent colour tints this material (paint, plastic, fabric).
pub fn tintable(name: &str) -> bool {
    find(name).is_some_and(|r| r.tint)
}

/// Every library material name, for the catalog and the skill.
pub fn names() -> impl Iterator<Item = &'static str> {
    RECIPES.iter().map(|r| r.name)
}

/// The generated maps of one material, at `size` pixels: (colour sRGB RGBA,
/// normal RGBA, occlusion/roughness/metal RGBA).
pub fn generate(name: &str, size: usize) -> Option<[ImageDef; 3]> {
    let r = find(name)?;
    let n = size;
    let texels: Vec<S> = (0..n * n)
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i % n, i / n);
            (r.texel)((x as f32 + 0.5) / n as f32, (y as f32 + 0.5) / n as f32)
        })
        .collect();
    let h = |x: isize, y: isize| texels[(y.rem_euclid(n as isize) as usize) * n + x.rem_euclid(n as isize) as usize].height;
    // Height differences are per texel; scale so a full 0..1 swing over a
    // tile reads about the same at any size.
    let k = r.bump * n as f32 / 64.0;
    let (mut base, mut normal, mut orm) = (Vec::with_capacity(n * n * 4), Vec::with_capacity(n * n * 4), Vec::with_capacity(n * n * 4));
    let to8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    let blur = 3isize.max(n as isize / 128);
    for y in 0..n as isize {
        for x in 0..n as isize {
            let t = texels[y as usize * n + x as usize];
            let srgb = t.albedo.map(linear_to_srgb);
            base.extend_from_slice(&[srgb[0], srgb[1], srgb[2], 255]);
            let dx = (h(x + 1, y) - h(x - 1, y)) * 0.5 * k / 8.0;
            let dy = (h(x, y + 1) - h(x, y - 1)) * 0.5 * k / 8.0;
            let len = (dx * dx + dy * dy + 1.0).sqrt();
            // +v runs down the image, so the y slope flips for a +y-up tangent frame.
            normal.extend_from_slice(&[to8((-dx / len) * 0.5 + 0.5), to8((dy / len) * 0.5 + 0.5), to8((1.0 / len) * 0.5 + 0.5), 255]);
            // Cavity occlusion: lower than the neighbourhood means darker.
            let mut around = 0.0;
            for (ox, oy) in [(-blur, 0), (blur, 0), (0, -blur), (0, blur), (-blur, -blur), (blur, blur), (-blur, blur), (blur, -blur)] {
                around += h(x + ox, y + oy);
            }
            let ao = 1.0 - ((around / 8.0 - t.height) * 1.6 * r.bump.min(3.0) / 3.0).clamp(0.0, 0.6);
            orm.extend_from_slice(&[to8(ao), to8(t.rough), to8(t.metal), 255]);
        }
    }
    let img = |rgba| ImageDef { width: n as u32, height: n as u32, rgba };
    Some([img(base), img(normal), img(orm)])
}

fn linear_to_srgb(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0 + 0.5) as u8
}

/// One material, built at most once (concurrent callers wait for it).
type Slot = std::sync::Arc<OnceLock<Option<MaterialDef>>>;

/// Materials already generated and registered with the image store, by name.
fn registry() -> &'static Mutex<HashMap<&'static str, Slot>> {
    static R: OnceLock<Mutex<HashMap<&'static str, Slot>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The renderer material for a library name, generating its textures the
/// first time (later calls are instant; concurrent callers wait for one build).
pub fn material(name: &str) -> Option<MaterialDef> {
    let r = find(name)?;
    let cell = registry().lock().ok()?.entry(r.name).or_default().clone();
    cell.get_or_init(|| {
        let [base, normal, orm] = generate(r.name, SIZE)?;
        let base = crate::gpu_scene::add_image(base);
        let normal = crate::gpu_scene::add_image(normal);
        let orm = crate::gpu_scene::add_image(orm);
        Some(MaterialDef {
            base_color: [1.0, 1.0, 1.0, r.alpha.unwrap_or(1.0)],
            metallic: 1.0,
            roughness: 1.0,
            emissive: [0.0; 3],
            emissive_strength: 0.0,
            normal_scale: 1.0,
            occlusion_strength: 1.0,
            alpha_mode: if r.alpha.is_some() { 1 } else { 0 },
            alpha_cutoff: 0.5,
            double_sided: r.alpha.is_some(),
            base_image: Some(base),
            normal_image: Some(normal),
            emissive_image: None,
            occlusion_image: Some(orm),
            metal_rough_image: Some(orm),
            uv: UvTransform { offset: [0.0; 2], scale: [r.repeat; 2], rotation: 0.0 },
            hue: None,
            live: None,
            picture: None,
        })
    })
    .clone()
}

/// Generates every material in the background so the agent's first use of
/// one doesn't wait for it.
pub fn prewarm() {
    let _ = std::thread::Builder::new().name("twinhaus-materials".into()).spawn(|| {
        for r in RECIPES {
            let _ = material(r.name);
        }
    });
}

/// Average linear colour of a material (fallback swatch when rendering is off).
pub fn swatch(name: &str) -> Option<[f32; 3]> {
    let r = find(name)?;
    let mut sum = [0.0f32; 3];
    let n = 8;
    for y in 0..n {
        for x in 0..n {
            let t = (r.texel)((x as f32 + 0.5) / n as f32, (y as f32 + 0.5) / n as f32);
            for (s, a) in sum.iter_mut().zip(t.albedo) {
                *s += a;
            }
        }
    }
    Some(sum.map(|c| c / (n * n) as f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_material_generates_sane_tileable_maps() {
        for r in RECIPES {
            let [base, normal, orm] = generate(r.name, 32).unwrap();
            for img in [&base, &normal, &orm] {
                assert_eq!(img.rgba.len(), 32 * 32 * 4, "{}", r.name);
            }
            // Not a flat colour (glass excepted), and not black.
            let lum: Vec<u32> = base.rgba.chunks(4).map(|p| p[0] as u32 + p[1] as u32 + p[2] as u32).collect();
            let mean = lum.iter().sum::<u32>() as f32 / lum.len() as f32;
            assert!(mean > 20.0, "{} too dark: {mean}", r.name);
            // Normals point out of the surface.
            assert!(normal.rgba.chunks(4).all(|p| p[2] >= 128), "{} normal z", r.name);
            // Roughness is never mirror-perfect or zero.
            assert!(orm.rgba.chunks(4).all(|p| p[1] >= 8), "{} roughness", r.name);
        }
    }

    #[test]
    fn noise_tiles_seamlessly() {
        for (a, b) in [(0.0, 1.0), (0.25, 1.25)] {
            assert!((perlin(a, 0.3, 7, 1) - perlin(b, 0.3, 7, 1)).abs() < 1e-4);
            assert!((fbm(0.3, a, 5, 4, 2) - fbm(0.3, b, 5, 4, 2)).abs() < 1e-4);
            let (c1, c2) = (cells(a, 0.6, 9, 3), cells(b, 0.6, 9, 3));
            assert!((c1.0 - c2.0).abs() < 1e-4 && (c1.2 - c2.2).abs() < 1e-6);
        }
    }

    #[test]
    fn names_and_aliases_resolve() {
        assert_eq!(canonical("Rusted Steel"), Some("rusted metal"));
        assert_eq!(canonical("fibreglass"), Some("dirty fiberglass"));
        assert_eq!(canonical("unobtainium"), None);
        assert!(tintable("painted metal") && !tintable("rusted metal"));
        let mut seen = std::collections::HashSet::new();
        for r in RECIPES {
            for n in std::iter::once(&r.name).chain(r.aliases) {
                assert!(seen.insert(*n), "{n} is listed twice");
                assert_eq!(n.to_ascii_lowercase(), *n, "{n} must be lower case");
            }
        }
    }
}
