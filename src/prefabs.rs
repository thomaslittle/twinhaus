//! Parametric prefab library: furniture, devices and room shells generated
//! from a kind + a few parameters.  This is what makes agent edits cheap — the
//! model sends `{"add": {"kind": "bed.queen", "at": [12, 4]}}` and the app
//! builds the geometry locally instead of the LLM describing meshes.
//!
//! All sizes are feet, `size = [width (x), height (y), depth (z)]`.  Geometry is
//! built in local space around the pivot: floor items have the pivot at the
//! centre of their footprint on the floor and face +z (toward the room);
//! wall items have the pivot on the wall plane and face out of it.

use glam::{Quat, Vec2, Vec3};
use std::sync::RwLock;

use crate::gpu_scene::Vertex;
use crate::scene_meta::{LightForm, Mount, Roof};

/// Which material a part uses.  Named materials come from the shipped GLB
/// (PBR textures); the colour is the fallback when the GLB lacks it.
#[derive(Clone, Debug, PartialEq)]
pub enum Mat {
    Named(&'static str, [f32; 3]),
    Flat {
        color: [f32; 3],
        metallic: f32,
        roughness: f32,
    },
    /// Emissive surface driven by the entity's Hue light (colour + brightness).
    Hue,
    /// Emissive screen image from a named GLB material, scaled by screen power.
    Screen(&'static str),
    /// A screen fed by a live source (a captured monitor), keyed like "display:0".
    Live(String),
    /// A printed picture: the image is the surface's colour (not a light).
    Picture(String),
    /// A library material whose base colour is the agent's colour (red
    /// painted metal keeps its chips and scratches).
    Tinted(&'static str, [f32; 3]),
    /// The daylit view through a window. Drawn with the see-through objects, so
    /// it casts no shadow and the sun comes in past it.
    Window,
}

impl Mat {
    pub fn key(&self) -> String {
        match self {
            Mat::Named(n, _) => format!("n:{n}"),
            Mat::Flat { color, metallic, roughness } => {
                format!("f:{:.3}:{:.3}:{:.3}:{metallic:.2}:{roughness:.2}", color[0], color[1], color[2])
            }
            Mat::Hue => "hue".into(),
            Mat::Screen(n) => format!("s:{n}"),
            Mat::Live(k) => format!("l:{k}"),
            Mat::Picture(k) => format!("p:{k}"),
            Mat::Tinted(n, c) => format!("t:{n}:{:.3}:{:.3}:{:.3}", c[0], c[1], c[2]),
            Mat::Window => "window".into(),
        }
    }
}

pub struct Part {
    pub mat: Mat,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub cutaway: bool,
}

pub struct Prefab {
    pub parts: Vec<Part>,
    pub mount: Mount,
    pub light: Option<(LightForm, Vec3)>,
    pub surface: Option<f32>,
    pub label: String,
    /// Screen entity (power toggles its emissive).
    pub screen: bool,
}

#[derive(Default)]
pub struct Builder {
    parts: Vec<Part>,
}

impl Builder {
    fn part(&mut self, mat: &Mat, cutaway: bool) -> &mut Part {
        let key = mat.key();
        let i = match self.parts.iter().position(|p| p.mat.key() == key && p.cutaway == cutaway) {
            Some(i) => i,
            None => {
                self.parts.push(Part { mat: mat.clone(), vertices: Vec::new(), indices: Vec::new(), cutaway });
                self.parts.len() - 1
            }
        };
        &mut self.parts[i]
    }

    fn quad_raw(&mut self, mat: &Mat, p: [Vec3; 4], uv: [Vec2; 4], cutaway: bool) {
        let n = (p[1] - p[0]).cross(p[3] - p[0]).normalize_or_zero();
        let t = (p[1] - p[0]).normalize_or_zero();
        let part = self.part(mat, cutaway);
        let base = part.vertices.len() as u32;
        for k in 0..4 {
            part.vertices.push(Vertex { pos: p[k].to_array(), normal: n.to_array(), tangent: [t.x, t.y, t.z, 1.0], uv: uv[k].to_array() });
        }
        part.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// Axis-aligned box with slightly rounded edges and planar UVs in feet.
    /// Real furniture never has knife edges; the rounded edge catches a
    /// highlight, which is most of what stops boxes reading as low-poly.
    fn cube(&mut self, mat: &Mat, lo: Vec3, hi: Vec3) {
        let half = (hi - lo) * 0.5;
        self.rounded_box(mat, lo + half, half, Quat::IDENTITY, bevel_for(half), false);
    }

    /// Box with half extents `half` rotated by `q`, every edge and corner
    /// rounded with radius `r` (clamped so it never exceeds the box). Normals
    /// are smooth across the rounding; UVs are planar in feet along the box's
    /// own axes, matching `cube_flat`, so tiling textures keep their scale.
    pub(crate) fn rounded_box(&mut self, mat: &Mat, c: Vec3, half: Vec3, q: Quat, r: f32, cutaway: bool) {
        let half = half.abs();
        let r = r.clamp(0.0, half.min_element());
        let round = r >= 1e-3;
        let r = if round { r } else { 0.0 };
        let inner = half - Vec3::splat(r);
        // Breakpoints along one face axis: the flat middle plus `ARC` steps
        // into each rounded edge. tan() spacing makes the arc steps equal in
        // angle; each face covers its half (45°) of the edge's quarter circle.
        const ARC: usize = 2;
        let axis = |h: f32, inn: f32| -> Vec<f32> {
            if !round {
                return vec![-h, h];
            }
            let mut t: Vec<f32> = (0..=ARC).rev().map(|k| -inn - r * (k as f32 / ARC as f32 * std::f32::consts::FRAC_PI_4).tan()).collect();
            t.extend((0..=ARC).map(|k| inn + r * (k as f32 / ARC as f32 * std::f32::consts::FRAC_PI_4).tan()));
            // Exact face edge at ±h so neighbouring faces share their seam.
            t[0] = -h;
            *t.last_mut().unwrap() = h;
            t
        };
        // (normal axis, sign, u axis, v axis) with u x v = normal.
        let faces: [(Vec3, Vec3, Vec3); 6] = [
            (Vec3::Z, Vec3::X, Vec3::Y),
            (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
            (Vec3::X, Vec3::NEG_Z, Vec3::Y),
            (Vec3::NEG_X, Vec3::Z, Vec3::Y),
            (Vec3::Y, Vec3::X, Vec3::NEG_Z),
            (Vec3::NEG_Y, Vec3::X, Vec3::Z),
        ];
        let s = 0.3;
        let comp = |v: Vec3, a: Vec3| v.dot(a.abs());
        // UVs are anchored in the box's frame (not its centre), so boxes side
        // by side continue each other's wood grain, as flat cubes always did.
        let anchor = q.inverse() * c;
        for (n, u, v) in faces {
            let us = axis(comp(half, u), comp(inner, u));
            let vs = axis(comp(half, v), comp(inner, v));
            let tangent = q * u;
            let part = self.part(mat, cutaway);
            let base = part.vertices.len() as u32;
            for &b in &vs {
                for &a in &us {
                    // Point on the sharp box, then pulled onto the rounded one.
                    let sharp = u * a + v * b + n * comp(half, n);
                    let core = sharp.clamp(-inner, inner);
                    let (local, nrm) = if round {
                        let nrm = (sharp - core).normalize_or_zero();
                        (core + nrm * r, nrm)
                    } else {
                        (sharp, n)
                    };
                    let at = anchor + sharp;
                    part.vertices.push(Vertex {
                        pos: (c + q * local).to_array(),
                        normal: (q * nrm).to_array(),
                        tangent: [tangent.x, tangent.y, tangent.z, 1.0],
                        uv: [at.dot(u) * s, at.dot(v) * s],
                    });
                }
            }
            let w = us.len() as u32;
            for j in 0..vs.len() as u32 - 1 {
                for i in 0..w - 1 {
                    let k = base + j * w + i;
                    part.indices.extend_from_slice(&[k, k + 1, k + w + 1, k, k + w + 1, k + w]);
                }
            }
        }
    }

    /// Axis-aligned box with hard edges (room shells, where pieces meet in seams).
    fn cube_flat(&mut self, mat: &Mat, lo: Vec3, hi: Vec3, cutaway: bool) {
        let s = 0.3;
        let (a, b) = (lo, hi);
        let uv = |u0: f32, v0: f32, u1: f32, v1: f32| {
            [Vec2::new(u0 * s, v0 * s), Vec2::new(u1 * s, v0 * s), Vec2::new(u1 * s, v1 * s), Vec2::new(u0 * s, v1 * s)]
        };
        // +z (front)
        self.quad_raw(
            mat,
            [Vec3::new(a.x, a.y, b.z), Vec3::new(b.x, a.y, b.z), Vec3::new(b.x, b.y, b.z), Vec3::new(a.x, b.y, b.z)],
            uv(a.x, a.y, b.x, b.y),
            cutaway,
        );
        // -z (back)
        self.quad_raw(
            mat,
            [Vec3::new(b.x, a.y, a.z), Vec3::new(a.x, a.y, a.z), Vec3::new(a.x, b.y, a.z), Vec3::new(b.x, b.y, a.z)],
            uv(b.x, a.y, a.x, b.y),
            cutaway,
        );
        // +x
        self.quad_raw(
            mat,
            [Vec3::new(b.x, a.y, b.z), Vec3::new(b.x, a.y, a.z), Vec3::new(b.x, b.y, a.z), Vec3::new(b.x, b.y, b.z)],
            uv(b.z, a.y, a.z, b.y),
            cutaway,
        );
        // -x
        self.quad_raw(
            mat,
            [Vec3::new(a.x, a.y, a.z), Vec3::new(a.x, a.y, b.z), Vec3::new(a.x, b.y, b.z), Vec3::new(a.x, b.y, a.z)],
            uv(a.z, a.y, b.z, b.y),
            cutaway,
        );
        // +y (top)
        self.quad_raw(
            mat,
            [Vec3::new(a.x, b.y, b.z), Vec3::new(b.x, b.y, b.z), Vec3::new(b.x, b.y, a.z), Vec3::new(a.x, b.y, a.z)],
            uv(a.x, b.z, b.x, a.z),
            cutaway,
        );
        // -y (bottom)
        self.quad_raw(
            mat,
            [Vec3::new(a.x, a.y, a.z), Vec3::new(b.x, a.y, a.z), Vec3::new(b.x, a.y, b.z), Vec3::new(a.x, a.y, b.z)],
            uv(a.x, a.z, b.x, b.z),
            cutaway,
        );
    }

    /// Vertical cylinder / frustum with caps (base centre `c`, height `h`).
    fn cone(&mut self, mat: &Mat, c: Vec3, r0: f32, r1: f32, h: f32, seg: usize) {
        let part = self.part(mat, false);
        let base = part.vertices.len() as u32;
        let slope = (r0 - r1) / h.max(1e-4);
        for i in 0..=seg {
            let a = i as f32 / seg as f32 * std::f32::consts::TAU;
            let (s, co) = a.sin_cos();
            let n = Vec3::new(co, slope, s).normalize();
            for (r, y) in [(r0, 0.0), (r1, h)] {
                part.vertices.push(Vertex {
                    pos: (c + Vec3::new(co * r, y, s * r)).to_array(),
                    normal: n.to_array(),
                    tangent: [-s, 0.0, co, 1.0],
                    uv: [i as f32 / seg as f32 * 2.0, y * 0.5],
                });
            }
        }
        for i in 0..seg as u32 {
            let k = base + i * 2;
            part.indices.extend_from_slice(&[k, k + 1, k + 3, k, k + 3, k + 2]);
        }
        for (r, y, up) in [(r0, 0.0, -1.0f32), (r1, h, 1.0)] {
            if r <= 1e-4 {
                continue;
            }
            let centre = part.vertices.len() as u32;
            part.vertices.push(Vertex {
                pos: (c + Vec3::new(0.0, y, 0.0)).to_array(),
                normal: [0.0, up, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
                uv: [0.5, 0.5],
            });
            for i in 0..=seg {
                let a = i as f32 / seg as f32 * std::f32::consts::TAU;
                let (s, co) = a.sin_cos();
                part.vertices.push(Vertex {
                    pos: (c + Vec3::new(co * r, y, s * r)).to_array(),
                    normal: [0.0, up, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                    uv: [0.5 + co * 0.5, 0.5 + s * 0.5],
                });
            }
            for i in 0..seg as u32 {
                if up > 0.0 {
                    part.indices.extend_from_slice(&[centre, centre + 2 + i, centre + 1 + i]);
                } else {
                    part.indices.extend_from_slice(&[centre, centre + 1 + i, centre + 2 + i]);
                }
            }
        }
    }

    /// Box with half extents `half`, rotated by `q` about its centre, edges
    /// rounded like `cube`.
    fn obox(&mut self, mat: &Mat, c: Vec3, half: Vec3, q: Quat) {
        self.rounded_box(mat, c, half, q, bevel_for(half.abs()), false);
    }

    /// UV sphere.
    fn sphere(&mut self, mat: &Mat, c: Vec3, r: f32, seg: usize, rings: usize) {
        let part = self.part(mat, false);
        let base = part.vertices.len() as u32;
        for j in 0..=rings {
            let v = j as f32 / rings as f32;
            let phi = v * std::f32::consts::PI;
            for i in 0..=seg {
                let u = i as f32 / seg as f32;
                let th = u * std::f32::consts::TAU;
                let n = Vec3::new(phi.sin() * th.cos(), phi.cos(), phi.sin() * th.sin());
                part.vertices.push(Vertex {
                    pos: (c + n * r).to_array(),
                    normal: n.to_array(),
                    tangent: [-th.sin(), 0.0, th.cos(), 1.0],
                    uv: [u, v],
                });
            }
        }
        let w = seg as u32 + 1;
        for j in 0..rings as u32 {
            for i in 0..seg as u32 {
                let a = base + j * w + i;
                part.indices.extend_from_slice(&[a, a + w, a + 1, a + 1, a + w, a + w + 1]);
            }
        }
    }

    /// A quad visible from both sides (thin edges and caps).
    fn quad2(&mut self, mat: &Mat, p: [Vec3; 4], cutaway: bool) {
        let uv = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y];
        self.quad_raw(mat, p, uv, cutaway);
        self.quad_raw(mat, [p[3], p[2], p[1], p[0]], uv, cutaway);
    }

    fn cyl(&mut self, mat: &Mat, c: Vec3, r: f32, h: f32, seg: usize) {
        self.cone(mat, c, r, r, h, seg);
    }

    /// Thin square tube between two points (legs, poles, arms).
    fn rod(&mut self, mat: &Mat, a: Vec3, b: Vec3, r: f32) {
        let d = b - a;
        let len = d.length();
        if len < 1e-4 {
            return;
        }
        let z = d / len;
        let x = if z.y.abs() < 0.9 { Vec3::Y.cross(z).normalize() } else { Vec3::X.cross(z).normalize() };
        let y = z.cross(x);
        let corners = |p: Vec3| [p + (x + y) * r, p + (-x + y) * r, p + (-x - y) * r, p + (x - y) * r];
        let ca = corners(a);
        let cb = corners(b);
        for k in 0..4 {
            let k2 = (k + 1) % 4;
            self.quad_raw(mat, [ca[k], ca[k2], cb[k2], cb[k]], [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y], false);
        }
    }

    /// A flat screen quad facing +z with 0..1 UVs.
    fn screen_z(&mut self, mat: &Mat, c: Vec3, w: f32, h: f32) {
        let (hw, hh) = (w / 2.0, h / 2.0);
        self.quad_raw(
            mat,
            [
                Vec3::new(c.x - hw, c.y - hh, c.z),
                Vec3::new(c.x + hw, c.y - hh, c.z),
                Vec3::new(c.x + hw, c.y + hh, c.z),
                Vec3::new(c.x - hw, c.y + hh, c.z),
            ],
            [Vec2::new(0.0, 1.0), Vec2::new(1.0, 1.0), Vec2::new(1.0, 0.0), Vec2::new(0.0, 0.0)],
            false,
        );
    }
}

/// Default edge rounding for a box: about 6 mm, less on thin boards so a
/// shelf stays a shelf rather than a pill.
pub fn bevel_for(half: Vec3) -> f32 {
    (half.min_element() * 0.35).min(0.02)
}

// ---- materials ----------------------------------------------------------------

pub const WALNUT: Mat = Mat::Named("Walnut", [0.24, 0.14, 0.075]);
pub const OAK: Mat = Mat::Named("Oak Floor", [0.42, 0.27, 0.15]);
pub const DARK_WOOD: Mat = Mat::Named("Dark Oak", [0.07, 0.045, 0.03]);
pub const STEEL_BLACK: Mat = Mat::Named("Blackened Steel", [0.018, 0.019, 0.022]);
pub const STEEL: Mat = Mat::Named("Brushed Steel", [0.42, 0.43, 0.45]);
pub const PLASTIC_BLACK: Mat = Mat::Named("Black Plastic", [0.010, 0.011, 0.013]);
pub const PLASTIC_DARK: Mat = Mat::Named("Dark Plastic", [0.035, 0.038, 0.045]);
pub const PLASTIC_WHITE: Mat = Mat::Named("White Plastic", [0.78, 0.78, 0.75]);
pub const LINEN: Mat = Mat::Named("Linen", [0.64, 0.62, 0.56]);
pub const PILLOW: Mat = Mat::Named("Pillow Linen", [0.55, 0.54, 0.50]);
pub const FUR: Mat = Mat::Named("Brown Faux Fur Duvet", [0.30, 0.175, 0.095]);
pub const RUG: Mat = Mat::Named("Wool Rug", [0.16, 0.17, 0.20]);
pub const LEATHER: Mat = Mat::Named("Black Leather", [0.028, 0.026, 0.025]);
pub const RUBBER: Mat = Mat::Named("Rubber", [0.012, 0.012, 0.012]);
pub const PLANT: Mat = Mat::Named("Plant Leaf", [0.035, 0.10, 0.045]);
pub const TERRACOTTA: Mat = Mat::Named("Terracotta", [0.28, 0.12, 0.07]);
pub const SHADE: Mat = Mat::Named("Lamp Shade", [0.78, 0.72, 0.60]);
pub const FOIL: Mat = Mat::Named("Foil Insulation", [0.62, 0.63, 0.64]);
pub const TRIM: Mat = Mat::Named("Painted Trim", [0.78, 0.76, 0.70]);
pub const CEILING: Mat = Mat::Named("Ceiling Paint", [0.82, 0.80, 0.76]);
pub const MESH: Mat = Mat::Named("Chair Mesh", [0.035, 0.035, 0.04]);
pub const QUILT: Mat = Mat::Named("Quilted Box Spring", [0.78, 0.76, 0.70]);

pub fn flat(color: [f32; 3], roughness: f32) -> Mat {
    Mat::Flat { color, metallic: 0.0, roughness }
}

/// Named surface materials the agent may ask for: the sample home's own
/// (authored in Blender) first, then the procedural library in `materials.rs`.
pub fn material_named(name: &str) -> Option<Mat> {
    let n = name.trim().to_ascii_lowercase();
    let authored = match n.as_str() {
        "walnut" => Some(WALNUT),
        "oak" | "wood" | "light wood" => Some(OAK),
        "dark wood" | "espresso" => Some(DARK_WOOD),
        "metal" | "black metal" => Some(STEEL_BLACK),
        "steel" | "aluminium" | "aluminum" => Some(STEEL),
        "fur" | "faux fur" => Some(FUR),
        "linen" | "fabric" => Some(LINEN),
        "leather" => Some(LEATHER),
        "foil" | "insulation" => Some(FOIL),
        "carpet" => Some(RUG),
        "mesh" => Some(MESH),
        _ => None,
    };
    authored.or_else(|| {
        let canonical = crate::materials::canonical(&n)?;
        Some(Mat::Named(canonical, crate::materials::swatch(canonical).unwrap_or([0.5; 3])))
    })
}

/// "#rrggbb", "rrggbb" or a colour word -> linear-ish RGB for flat materials.
pub fn parse_color(s: &str) -> Option<[f32; 3]> {
    let t = s.trim().trim_start_matches('#');
    if t.len() == 6 && t.chars().all(|c| c.is_ascii_hexdigit()) {
        let v = u32::from_str_radix(t, 16).ok()?;
        let srgb = [(v >> 16) & 255, (v >> 8) & 255, v & 255].map(|c| c as f32 / 255.0);
        return Some(srgb.map(crate::gpu::srgb_to_linear));
    }
    let srgb: [f32; 3] = match s.trim().to_ascii_lowercase().as_str() {
        "white" => [0.92, 0.91, 0.88],
        "black" => [0.04, 0.04, 0.045],
        "grey" | "gray" => [0.45, 0.45, 0.46],
        "charcoal" => [0.18, 0.18, 0.19],
        "beige" | "cream" => [0.85, 0.78, 0.64],
        "brown" => [0.42, 0.26, 0.15],
        "tan" => [0.70, 0.55, 0.38],
        "red" => [0.70, 0.12, 0.10],
        "burgundy" | "oxblood" => [0.40, 0.08, 0.10],
        "orange" => [0.90, 0.45, 0.12],
        "yellow" | "mustard" => [0.85, 0.65, 0.15],
        "green" => [0.20, 0.45, 0.22],
        "sage" => [0.55, 0.62, 0.50],
        "olive" => [0.40, 0.42, 0.20],
        "teal" => [0.10, 0.45, 0.45],
        "blue" => [0.15, 0.30, 0.65],
        "navy" => [0.08, 0.12, 0.28],
        "purple" => [0.38, 0.20, 0.50],
        "pink" => [0.88, 0.55, 0.62],
        _ => return None,
    };
    Some(srgb.map(crate::gpu::srgb_to_linear))
}

/// Soft furnishings: a colour is dyed into library cloth instead of a flat
/// paint, and an explicit material still wins.
fn cloth(lib: &'static str, default: [f32; 3], color: Option<&str>, material: Option<&str>) -> Mat {
    if material.is_some_and(|m| material_named(m).is_some()) {
        return main_mat(flat(default, 0.9), color, material);
    }
    Mat::Tinted(lib, color.and_then(parse_color).unwrap_or(default))
}

/// The "main" surface of a prefab: an explicit material, a colour, or the default.
fn main_mat(default: Mat, color: Option<&str>, material: Option<&str>) -> Mat {
    if let Some(m) = material.and_then(material_named) {
        // Paint, plastic, fabric and glass take the colour as their tint.
        if let (Mat::Named(name, _), Some(c)) = (&m, color.and_then(parse_color)) {
            if crate::materials::tintable(name) {
                return Mat::Tinted(name, c);
            }
        }
        return m;
    }
    if let Some(c) = color.and_then(parse_color) {
        return flat(c, 0.75);
    }
    default
}

// ---- catalog --------------------------------------------------------------------

pub struct KindInfo {
    pub kind: &'static str,
    pub size: [f32; 3],
    pub note: &'static str,
}

/// Every kind the agent can place, with default size (w, h, d) in feet.
pub const CATALOG: &[KindInfo] = &[
    KindInfo { kind: "bed.twin", size: [3.4, 2.1, 6.3], note: "duvet colour via color" },
    KindInfo { kind: "bed.full", size: [4.6, 2.1, 6.3], note: "" },
    KindInfo { kind: "bed.queen", size: [5.1, 2.2, 6.8], note: "" },
    KindInfo { kind: "bed.king", size: [6.5, 2.2, 6.8], note: "" },
    KindInfo { kind: "desk", size: [5.0, 2.5, 2.5], note: "surface; material walnut/oak/white" },
    KindInfo { kind: "table", size: [5.0, 2.5, 3.0], note: "dining table, surface" },
    KindInfo { kind: "table.coffee", size: [3.6, 1.4, 2.0], note: "surface" },
    KindInfo { kind: "table.side", size: [1.6, 2.0, 1.6], note: "surface" },
    KindInfo { kind: "nightstand", size: [1.6, 2.0, 1.4], note: "surface" },
    KindInfo { kind: "chair.office", size: [2.4, 3.6, 2.2], note: "ergonomic mesh chair" },
    KindInfo { kind: "chair", size: [1.5, 2.9, 1.6], note: "dining chair" },
    KindInfo { kind: "sofa", size: [7.0, 2.8, 3.0], note: "color" },
    KindInfo { kind: "armchair", size: [3.0, 2.8, 3.0], note: "color" },
    KindInfo { kind: "shelf", size: [3.0, 6.0, 1.1], note: "bookshelf, surface on top" },
    KindInfo { kind: "dresser", size: [4.0, 3.0, 1.6], note: "surface" },
    KindInfo { kind: "loft", size: [4.0, 6.5, 8.0], note: "raised sleeping/storage deck; h = deck height; rail and ladder face the room automatically; surface (bed.* with y=h sits on it)" },
    KindInfo { kind: "wardrobe", size: [4.0, 7.0, 2.0], note: "" },
    KindInfo { kind: "counter", size: [6.0, 3.0, 2.0], note: "kitchen counter, surface" },
    KindInfo { kind: "fridge", size: [2.6, 6.0, 2.6], note: "" },
    KindInfo { kind: "fridge.mini", size: [1.4, 2.9, 1.4], note: "surface" },
    KindInfo { kind: "tv", size: [5.5, 3.2, 0.2], note: "wall; inches param sets size (16:9)" },
    KindInfo { kind: "tv.stand", size: [5.5, 3.6, 1.3], note: "TV on a media console" },
    KindInfo { kind: "monitor", size: [2.3, 1.9, 0.8], note: "desk monitor; inches param" },
    KindInfo { kind: "monitors.live", size: [6.0, 2.6, 1.6], note: "the user's real monitors (sizes and arrangement from Windows) showing their live screens; put on a desk" },
    KindInfo { kind: "pc", size: [0.8, 1.6, 1.5], note: "PC tower" },
    KindInfo { kind: "laptop", size: [1.2, 0.8, 0.9], note: "" },
    KindInfo { kind: "speaker", size: [0.6, 1.0, 0.6], note: "" },
    KindInfo { kind: "soundbar", size: [3.0, 0.25, 0.35], note: "" },
    KindInfo { kind: "smart_display", size: [0.7, 0.6, 0.35], note: "Nest Hub / Echo Show" },
    KindInfo { kind: "lamp.floor", size: [1.0, 6.0, 1.0], note: "Hue light" },
    KindInfo { kind: "lamp.desk", size: [0.6, 1.2, 0.8], note: "Hue light" },
    KindInfo { kind: "lamp.table", size: [1.0, 2.0, 1.0], note: "Hue light" },
    KindInfo { kind: "light.ceiling", size: [1.4, 0.6, 1.4], note: "Hue light, hangs from ceiling" },
    KindInfo { kind: "light.strip", size: [3.5, 0.15, 0.15], note: "Hue strip, wall" },
    KindInfo { kind: "rug", size: [6.0, 0.05, 4.0], note: "color/material" },
    KindInfo { kind: "plant", size: [1.4, 2.8, 1.4], note: "" },
    KindInfo { kind: "plant.small", size: [0.6, 1.0, 0.6], note: "" },
    KindInfo { kind: "window", size: [3.0, 4.0, 0.3], note: "wall; y = sill height" },
    KindInfo { kind: "door", size: [3.0, 6.8, 0.3], note: "wall" },
    KindInfo { kind: "mirror", size: [2.0, 5.0, 0.1], note: "wall" },
    KindInfo { kind: "art", size: [3.0, 2.0, 0.08], note: "framed picture, wall; image: shows an attached photo; color" },
    KindInfo { kind: "poster", size: [2.0, 3.0, 0.03], note: "unframed print, wall; image" },
    KindInfo { kind: "photo.frame", size: [0.7, 0.9, 0.3], note: "standing photo frame for desks and shelves; image" },
    KindInfo { kind: "thermostat", size: [0.33, 0.33, 0.1], note: "wall; Home Assistant climate" },
    KindInfo { kind: "lock", size: [0.25, 0.5, 0.12], note: "wall, beside a door; Home Assistant lock" },
    KindInfo { kind: "plug", size: [0.22, 0.28, 0.18], note: "smart plug or switch" },
    KindInfo { kind: "sensor", size: [0.25, 0.1, 0.25], note: "temperature, motion or door sensor" },
    KindInfo { kind: "custom", size: [2.0, 2.0, 2.0], note: "any object built from parts (see skill): match a specific product from a photo" },
    KindInfo { kind: "box", size: [2.0, 2.0, 2.0], note: "anything else: size + color" },
];

pub fn info(kind: &str) -> Option<&'static KindInfo> {
    CATALOG.iter().find(|k| k.kind == kind)
}

/// Compact catalog text for the agent (~40 tokens per line budget).
pub fn catalog_text() -> String {
    let mut out = String::from("kind  default size [w,h,d] ft  notes\n");
    for k in CATALOG {
        out.push_str(&format!("{}  [{},{},{}]  {}\n", k.kind, k.size[0], k.size[1], k.size[2], k.note));
    }
    out.push_str("materials (material:, * takes color as a tint): walnut, oak, dark wood, black metal, steel, fur, linen, leather, foil, carpet, mesh");
    for name in crate::materials::names() {
        let star = if crate::materials::tintable(name) { "*" } else { "" };
        out.push_str(&format!(", {name}{star}"));
    }
    out.push('\n');
    out
}

#[derive(Default)]
pub struct Params<'a> {
    pub size: Option<[f32; 3]>,
    pub color: Option<&'a str>,
    pub material: Option<&'a str>,
    pub inches: Option<f32>,
    /// A picture (file path) for art, posters and photo frames.
    pub image: Option<&'a str>,
    /// Parts of a `custom` object.
    pub parts: Option<&'a serde_json::Value>,
}

/// Live texture key for a picture file.
pub fn picture_key(path: &str) -> String {
    format!("pic:{path}")
}

/// Kinds that can show a picture.
pub fn shows_picture(kind: &str) -> bool {
    matches!(kind, "art" | "poster" | "photo.frame")
}

/// Builds a prefab.  Unknown kinds become a coloured box so nothing fails hard.
pub fn build(kind: &str, p: &Params) -> Prefab {
    let info = info(kind).unwrap_or(&CATALOG[CATALOG.len() - 1]);
    let mut size = p.size.unwrap_or(info.size);
    if let Some(inches) = p.inches {
        // 16:9 diagonal in inches -> feet
        let w = inches * 0.8716 / 12.0;
        let h = inches * 0.4903 / 12.0;
        match kind {
            "tv" => size = [w + 0.1, h + 0.1, size[2]],
            "tv.stand" => size = [w.max(size[0]), h + 1.9, size[2]],
            "monitor" => size = [w + 0.06, h + 0.55, size[2]],
            _ => {}
        }
    }
    let [w, h, d] = size.map(|v| v.max(0.05));
    let (hw, hd) = (w / 2.0, d / 2.0);
    let mut b = Builder::default();
    let mut mount = Mount::Floor;
    let mut light = None;
    let mut surface = None;
    let mut screen = false;
    let col = p.color;
    let mat = p.material;

    match kind {
        k if k.starts_with("bed.") => {
            let frame_h = 0.45;
            b.cube(&STEEL_BLACK, Vec3::new(-hw + 0.05, 0.0, -hd + 0.05), Vec3::new(hw - 0.05, frame_h, hd - 0.05));
            b.cube(&QUILT, Vec3::new(-hw, frame_h, -hd), Vec3::new(hw, h * 0.56, hd));
            b.cube(&LINEN, Vec3::new(-hw + 0.02, h * 0.56, -hd + 0.02), Vec3::new(hw - 0.02, h * 0.86, hd - 0.02));
            let duvet = main_mat(FUR, col, mat);
            b.cube(&duvet, Vec3::new(-hw - 0.06, h * 0.72, -hd + d * 0.18), Vec3::new(hw + 0.06, h * 0.93, hd + 0.08));
            let pw = (w - 0.5) / if w > 4.0 { 2.0 } else { 1.0 };
            let n = if w > 4.0 { 2 } else { 1 };
            for i in 0..n {
                let x0 = -hw + 0.25 + i as f32 * pw;
                b.cube(&PILLOW, Vec3::new(x0 + 0.05, h * 0.86, -hd + 0.2), Vec3::new(x0 + pw - 0.05, h * 1.0, -hd + 0.2 + d * 0.13));
            }
            b.cube(&duvet, Vec3::new(-hw, 0.6, -hd - 0.12), Vec3::new(hw, h * 1.25, -hd)); // headboard
            surface = Some(h * 0.93);
        }
        "desk" | "table" | "table.coffee" | "table.side" | "nightstand" | "counter" | "dresser" => {
            let top = main_mat(if kind == "counter" { flat([0.85, 0.84, 0.82], 0.3) } else { WALNUT }, col, mat);
            let t = if kind == "counter" { 0.12 } else { 0.12f32.min(h * 0.1) };
            b.cube(&top, Vec3::new(-hw, h - t, -hd), Vec3::new(hw, h, hd));
            match kind {
                "nightstand" | "dresser" | "counter" => {
                    let body = if kind == "counter" { flat([0.20, 0.21, 0.23], 0.6) } else { top.clone() };
                    b.cube(&body, Vec3::new(-hw + 0.03, 0.15, -hd + 0.03), Vec3::new(hw - 0.03, h - t, hd - 0.05));
                    let rows = if kind == "dresser" { 3 } else { 2 };
                    for r in 0..rows {
                        let y0 = 0.25 + r as f32 * (h - t - 0.35) / rows as f32;
                        let y1 = y0 + (h - t - 0.35) / rows as f32 - 0.06;
                        b.cube(&DARK_WOOD, Vec3::new(-hw + 0.08, y0, hd - 0.05), Vec3::new(hw - 0.08, y1, hd - 0.02));
                        b.cube(
                            &STEEL,
                            Vec3::new(-0.15, (y0 + y1) / 2.0 - 0.02, hd - 0.02),
                            Vec3::new(0.15, (y0 + y1) / 2.0 + 0.02, hd + 0.02),
                        );
                    }
                }
                _ => {
                    let leg = if kind == "table.coffee" { 0.08 } else { 0.065 };
                    for (sx, sz) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                        let c = Vec3::new(sx * (hw - 0.15), 0.0, sz * (hd - 0.15));
                        b.cube(&STEEL_BLACK, c - Vec3::new(leg, 0.0, leg), c + Vec3::new(leg, h - t, leg));
                    }
                }
            }
            surface = Some(h);
        }
        "chair.office" => {
            let seat_y = 1.46 * (h / 3.6);
            let r = (w.min(d)) * 0.47;
            b.cyl(&STEEL_BLACK, Vec3::new(0.0, 0.25, 0.0), 0.15, 0.14, 16);
            for k in 0..5 {
                let a = k as f32 * std::f32::consts::TAU / 5.0 + 0.3;
                let e = Vec3::new(a.cos() * r, 0.16, a.sin() * r);
                b.rod(&STEEL_BLACK, Vec3::new(0.0, 0.3, 0.0), e, 0.045);
                b.cyl(&RUBBER, e - Vec3::new(0.0, 0.16, 0.0), 0.08, 0.12, 10);
            }
            b.cyl(&STEEL, Vec3::new(0.0, 0.3, 0.0), 0.055, seat_y - 0.4, 12);
            let seat = main_mat(flat([0.16, 0.035, 0.04], 0.7), col, mat);
            b.cube(&seat, Vec3::new(-0.8, seat_y, -0.75), Vec3::new(0.8, seat_y + 0.22, 0.68));
            b.rod(&STEEL_BLACK, Vec3::new(0.0, seat_y, 0.7), Vec3::new(0.0, seat_y + 2.1, 1.0), 0.07);
            for i in 0..11 {
                let t = i as f32 / 10.0;
                let half = 0.48 + 0.24 * (t.min(1.0) * 1.15 * std::f32::consts::PI * 0.62).sin();
                let y = seat_y + 0.42 + t * 1.62;
                let z = 0.76 + t * 0.26;
                b.cube(&MESH, Vec3::new(-half, y - 0.055, z - 0.04), Vec3::new(half, y + 0.055, z + 0.04));
            }
            for s in [-1.0f32, 1.0] {
                let ax = s * (w / 2.0 - 0.12);
                b.cube(&seat, Vec3::new(ax - 0.11, seat_y + 0.8, -0.3), Vec3::new(ax + 0.11, seat_y + 0.88, 0.4));
                b.rod(&STEEL_BLACK, Vec3::new(ax, seat_y, 0.22), Vec3::new(ax, seat_y + 0.8, 0.22), 0.04);
            }
        }
        "chair" => {
            let m = main_mat(OAK, col, mat);
            let sy = h * 0.6;
            b.cube(&m, Vec3::new(-hw, sy - 0.1, -hd), Vec3::new(hw, sy, hd));
            b.cube(&m, Vec3::new(-hw, sy, hd - 0.12), Vec3::new(hw, h, hd));
            for (sx, sz) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let c = Vec3::new(sx * (hw - 0.08), 0.0, sz * (hd - 0.08));
                b.cube(&m, c - Vec3::new(0.05, 0.0, 0.05), c + Vec3::new(0.05, sy - 0.1, 0.05));
            }
        }
        "sofa" | "armchair" => {
            let fabric = cloth("canvas", [0.30, 0.31, 0.33], col, mat);
            let arm = if kind == "sofa" { 0.55 } else { 0.5 };
            b.cube(&STEEL_BLACK, Vec3::new(-hw + 0.2, 0.0, -hd + 0.2), Vec3::new(hw - 0.2, 0.3, hd - 0.2));
            b.cube(&fabric, Vec3::new(-hw, 0.3, -hd), Vec3::new(hw, 1.2, hd));
            b.cube(&fabric, Vec3::new(-hw, 1.2, hd - 0.75), Vec3::new(hw, h, hd)); // back at +z? keep back at rear
            b.cube(&fabric, Vec3::new(-hw, 1.2, -hd), Vec3::new(-hw + arm, 2.0, hd - 0.75));
            b.cube(&fabric, Vec3::new(hw - arm, 1.2, -hd), Vec3::new(hw, 2.0, hd - 0.75));
            let n = ((w - 2.0 * arm) / 2.2).round().max(1.0) as usize;
            let cw = (w - 2.0 * arm) / n as f32;
            for i in 0..n {
                let x0 = -hw + arm + i as f32 * cw;
                b.cube(&fabric, Vec3::new(x0 + 0.03, 1.2, -hd + 0.05), Vec3::new(x0 + cw - 0.03, 1.55, hd - 0.8));
            }
        }
        "shelf" => {
            let m = main_mat(DARK_WOOD, col, mat);
            b.cube(&m, Vec3::new(-hw, 0.0, -hd), Vec3::new(-hw + 0.08, h, hd));
            b.cube(&m, Vec3::new(hw - 0.08, 0.0, -hd), Vec3::new(hw, h, hd));
            b.cube(&m, Vec3::new(-hw, 0.0, -hd), Vec3::new(hw, h, -hd + 0.04));
            let levels = ((h / 1.2).round() as usize).max(2);
            for l in 0..=levels {
                let y = l as f32 * (h - 0.08) / levels as f32;
                b.cube(&m, Vec3::new(-hw + 0.08, y, -hd), Vec3::new(hw - 0.08, y + 0.08, hd));
                if l < levels {
                    // a few books
                    let mut x = -hw + 0.15;
                    let mut i = 0;
                    while x < hw - 0.4 && i < 9 {
                        let bw = 0.12 + 0.06 * ((i * 7 + l * 3) % 4) as f32;
                        let bh = 0.55 + 0.08 * ((i * 5 + l) % 3) as f32;
                        let tint = [[0.35, 0.12, 0.08], [0.10, 0.18, 0.30], [0.55, 0.45, 0.30], [0.15, 0.25, 0.15]][(i + l) % 4];
                        b.cube(
                            &flat(tint, 0.8),
                            Vec3::new(x, y + 0.08, -hd + 0.1),
                            Vec3::new(x + bw, y + 0.08 + bh.min((h - 0.08) / levels as f32 - 0.15), hd - 0.1),
                        );
                        x += bw + 0.02;
                        i += 1;
                    }
                }
            }
            surface = Some(h);
        }
        "loft" => {
            let m = main_mat(OAK, col, mat);
            let deck = 0.35f32.min(h * 0.2);
            let y0 = h - deck;
            b.cube(&m, Vec3::new(-hw, y0, -hd), Vec3::new(hw, h, hd));
            // Beams under the deck and four posts.
            for sz in [-1.0f32, 1.0] {
                b.cube(&DARK_WOOD, Vec3::new(-hw, y0 - 0.4, sz * (hd - 0.12) - 0.12), Vec3::new(hw, y0, sz * (hd - 0.12) + 0.12));
            }
            for (sx, sz) in [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let c = Vec3::new(sx * (hw - 0.14), 0.0, sz * (hd - 0.14));
                b.cube(&DARK_WOOD, c - Vec3::new(0.14, 0.0, 0.14), c + Vec3::new(0.14, y0, 0.14));
            }
            // Guard rail along the open +x edge, with a gap in the middle for
            // the ladder (symmetric, so turning the loft around keeps it centred).
            let rail_h = 1.3;
            let gap = 1.8f32.min(d * 0.4);
            for (z0, z1) in [(-hd, -gap / 2.0), (gap / 2.0, hd)] {
                b.cube(&DARK_WOOD, Vec3::new(hw - 0.12, h + rail_h - 0.1, z0), Vec3::new(hw, h + rail_h, z1));
                let n = ((z1 - z0) / 0.75).floor().max(1.0) as usize;
                for i in 0..=n {
                    let z = z0 + 0.06 + i as f32 * (z1 - z0 - 0.12) / n as f32;
                    b.cube(&DARK_WOOD, Vec3::new(hw - 0.1, h, z - 0.05), Vec3::new(hw - 0.02, h + rail_h - 0.1, z + 0.05));
                }
            }
            // Ladder leaning on the open edge.
            let (lz0, lz1) = (-gap / 2.0 + 0.2, gap / 2.0 - 0.2);
            let foot = hw + (h * 0.28).min(2.2);
            for z in [lz0, lz1] {
                b.rod(&STEEL_BLACK, Vec3::new(foot, 0.05, z), Vec3::new(hw + 0.05, h + 0.9, z), 0.045);
            }
            let rungs = (h / 0.95).floor() as usize;
            for r in 1..=rungs {
                let t = r as f32 / (rungs as f32 + 0.9);
                let x = foot + (hw + 0.05 - foot) * t;
                b.rod(&STEEL_BLACK, Vec3::new(x, (h + 0.9) * t, lz0), Vec3::new(x, (h + 0.9) * t, lz1), 0.035);
            }
            surface = Some(h);
        }
        "wardrobe" => {
            let m = main_mat(OAK, col, mat);
            b.cube(&m, Vec3::new(-hw, 0.0, -hd), Vec3::new(hw, h, hd - 0.05));
            b.cube(&DARK_WOOD, Vec3::new(-0.02, 0.2, hd - 0.05), Vec3::new(0.02, h - 0.2, hd));
            for s in [-1.0f32, 1.0] {
                b.cube(&STEEL, Vec3::new(s * 0.15 - 0.02, h * 0.45, hd), Vec3::new(s * 0.15 + 0.02, h * 0.6, hd + 0.05));
            }
        }
        "fridge" | "fridge.mini" => {
            let m = main_mat(if kind == "fridge" { flat([0.55, 0.56, 0.58], 0.3) } else { PLASTIC_BLACK }, col, mat);
            b.cube(&m, Vec3::new(-hw, 0.05, -hd), Vec3::new(hw, h, hd - 0.06));
            b.cube(&m, Vec3::new(-hw + 0.03, 0.12, hd - 0.06), Vec3::new(hw - 0.03, h - 0.06, hd));
            b.cube(&STEEL, Vec3::new(hw - 0.25, h * 0.35, hd), Vec3::new(hw - 0.18, h * 0.75, hd + 0.06));
            if kind == "fridge" {
                b.cube(&STEEL_BLACK, Vec3::new(-hw + 0.03, h * 0.62, hd - 0.01), Vec3::new(hw - 0.03, h * 0.63, hd + 0.005));
            } else {
                surface = Some(h);
            }
        }
        "tv" => {
            mount = Mount::WallX;
            // wall-mounted: pivot on the wall plane, facing +z in local space
            b.cube(&PLASTIC_BLACK, Vec3::new(-hw, -h / 2.0, 0.0), Vec3::new(hw, h / 2.0, d.min(0.15)));
            b.screen_z(&Mat::Screen("TV Screen"), Vec3::new(0.0, 0.0, d.min(0.15) + 0.006), w - 0.12, h - 0.12);
            screen = true;
        }
        "tv.stand" => {
            let m = main_mat(WALNUT, col, mat);
            b.cube(&m, Vec3::new(-hw, 0.1, -hd), Vec3::new(hw, 1.7, hd));
            let tw = w - 0.2;
            let th = (h - 1.9).max(1.0);
            b.cube(&STEEL_BLACK, Vec3::new(-0.4, 1.7, -0.3), Vec3::new(0.4, 1.75, 0.1));
            b.cube(&STEEL_BLACK, Vec3::new(-0.06, 1.75, -0.2), Vec3::new(0.06, 2.0, -0.1));
            b.cube(&PLASTIC_BLACK, Vec3::new(-tw / 2.0, 1.9, -0.18), Vec3::new(tw / 2.0, 1.9 + th, -0.08));
            b.screen_z(&Mat::Screen("TV Screen"), Vec3::new(0.0, 1.9 + th / 2.0, -0.074), tw - 0.1, th - 0.1);
            screen = true;
            surface = Some(1.7);
        }
        "monitors.live" => {
            build_monitor_array(&mut b, &displays());
            screen = true;
        }
        "monitor" => {
            let pw = w;
            let ph = (h - 0.55).max(0.6);
            b.cube(&STEEL_BLACK, Vec3::new(-0.3, 0.0, -0.4), Vec3::new(0.3, 0.035, 0.12));
            b.cube(&STEEL_BLACK, Vec3::new(-0.06, 0.03, -0.3), Vec3::new(0.06, 0.45 + ph * 0.45, -0.2));
            b.cube(&PLASTIC_BLACK, Vec3::new(-pw / 2.0, 0.45, -0.08), Vec3::new(pw / 2.0, 0.45 + ph, 0.0));
            b.screen_z(&Mat::Screen("Monitor Screen"), Vec3::new(0.0, 0.45 + ph / 2.0, 0.004), pw - 0.06, ph - 0.06);
            screen = true;
        }
        "pc" => {
            b.cube(&PLASTIC_BLACK, Vec3::new(-hw, 0.04, -hd), Vec3::new(hw, h, hd));
            b.cube(&PLASTIC_DARK, Vec3::new(-hw + 0.02, 0.06, hd), Vec3::new(hw - 0.02, h - 0.02, hd + 0.03));
            b.cube(
                &Mat::Named("LED Diffuser", [0.9, 0.9, 0.85]),
                Vec3::new(-hw + 0.07, 0.1, hd + 0.03),
                Vec3::new(hw - 0.07, 0.15, hd + 0.04),
            );
        }
        "laptop" => {
            b.cube(&STEEL, Vec3::new(-hw, 0.0, -hd), Vec3::new(hw, 0.05, hd));
            b.cube(&STEEL, Vec3::new(-hw, 0.05, -hd), Vec3::new(hw, h, -hd + 0.03));
            b.screen_z(&Mat::Screen("Monitor Screen"), Vec3::new(0.0, (h + 0.05) / 2.0, -hd + 0.035), w - 0.1, h - 0.15);
            screen = true;
        }
        "speaker" => {
            let m = main_mat(PLASTIC_BLACK, col, mat);
            b.cyl(&m, Vec3::ZERO, hw.min(hd), h, 24);
        }
        "soundbar" => {
            b.cube(&PLASTIC_BLACK, Vec3::new(-hw, 0.0, -hd), Vec3::new(hw, h, hd));
            b.cube(&PLASTIC_DARK, Vec3::new(-hw + 0.05, 0.03, hd), Vec3::new(hw - 0.05, h - 0.03, hd + 0.01));
        }
        "smart_display" => {
            b.cube(&PLASTIC_WHITE, Vec3::new(-hw * 0.9, 0.0, -hd), Vec3::new(hw * 0.9, 0.16, hd));
            b.cube(&PLASTIC_WHITE, Vec3::new(-hw, 0.12, -0.03), Vec3::new(hw, h, 0.03));
            b.screen_z(&Mat::Screen("Hub Screen"), Vec3::new(0.0, (h + 0.12) / 2.0, 0.034), w - 0.06, h - 0.18);
            screen = true;
        }
        "lamp.floor" => {
            b.cyl(&STEEL_BLACK, Vec3::ZERO, 0.4f32.min(hw), 0.06, 32);
            b.cyl(&STEEL_BLACK, Vec3::ZERO, 0.03, h - 0.4, 12);
            b.cone(&SHADE, Vec3::new(0.0, h - 0.42, 0.0), 0.14, hw.max(0.35), 0.38, 40);
            b.cyl(&Mat::Hue, Vec3::new(0.0, h - 0.1, 0.0), hw.max(0.35) * 0.82, 0.02, 40);
            light = Some((LightForm::Floor, Vec3::new(0.0, h - 0.12, 0.0)));
        }
        "lamp.desk" => {
            b.cyl(&STEEL_BLACK, Vec3::ZERO, 0.28f32.min(hw), 0.05, 24);
            b.rod(&STEEL_BLACK, Vec3::new(0.0, 0.05, -0.1), Vec3::new(0.0, h * 0.62, -0.18), 0.03);
            b.rod(&STEEL_BLACK, Vec3::new(0.0, h * 0.62, -0.18), Vec3::new(0.0, h * 0.9, hd * 0.6), 0.03);
            b.cone(&STEEL_BLACK, Vec3::new(0.0, h * 0.78, hd * 0.65), 0.28, 0.12, 0.26, 24);
            b.cyl(&Mat::Hue, Vec3::new(0.0, h * 0.77, hd * 0.65), 0.25, 0.02, 24);
            light = Some((LightForm::Desk, Vec3::new(0.0, h * 0.76, hd * 0.65)));
        }
        "lamp.table" => {
            let m = main_mat(TERRACOTTA, col, mat);
            b.cone(&m, Vec3::ZERO, hw * 0.45, hw * 0.25, h * 0.55, 24);
            b.cone(&SHADE, Vec3::new(0.0, h * 0.55, 0.0), hw, hw * 0.65, h * 0.45, 32);
            b.cyl(&Mat::Hue, Vec3::new(0.0, h * 0.56, 0.0), hw * 0.8, 0.02, 32);
            light = Some((LightForm::Desk, Vec3::new(0.0, h * 0.7, 0.0)));
        }
        "light.ceiling" => {
            mount = Mount::Ceiling;
            // pivot at the ceiling; geometry hangs below
            b.cyl(&STEEL_BLACK, Vec3::new(0.0, -0.05, 0.0), 0.15, 0.05, 20);
            b.cyl(&STEEL_BLACK, Vec3::new(0.0, -h, 0.0), 0.02, h, 8);
            b.cyl(&STEEL_BLACK, Vec3::new(0.0, -h - 0.2, 0.0), hw, 0.2, 48);
            b.cyl(&Mat::Hue, Vec3::new(0.0, -h - 0.215, 0.0), hw * 0.86, 0.015, 48);
            light = Some((LightForm::Ceiling, Vec3::new(0.0, -h - 0.3, 0.0)));
        }
        "light.strip" => {
            mount = Mount::WallZ;
            b.cube(&Mat::Named("Anodized Aluminium", [0.2, 0.21, 0.23]), Vec3::new(-hw, -h / 2.0, 0.0), Vec3::new(hw, h / 2.0, d));
            b.cube(&Mat::Hue, Vec3::new(-hw + 0.04, -h / 2.0 + 0.03, d), Vec3::new(hw - 0.04, h / 2.0 - 0.03, d + 0.015));
            light = Some((LightForm::Strip, Vec3::new(0.0, 0.0, d + 0.1)));
        }
        "rug" => {
            let named = mat.is_some_and(|m| material_named(m).is_some());
            let m = if col.is_some() && !named { cloth("wool", [0.16, 0.17, 0.20], col, mat) } else { main_mat(RUG, col, mat) };
            b.cube(&m, Vec3::new(-hw, 0.0, -hd), Vec3::new(hw, h.min(0.06), hd));
        }
        "plant" | "plant.small" => {
            let pr = hw.min(hd) * 0.45;
            b.cone(&TERRACOTTA, Vec3::ZERO, pr * 0.8, pr, h * 0.22, 24);
            let leaves = if kind == "plant" { 12 } else { 7 };
            for k in 0..leaves {
                let a = k as f32 * std::f32::consts::TAU / leaves as f32;
                let rr = hw * (0.45 + 0.3 * ((k * 37 % 10) as f32 / 10.0));
                let top = Vec3::new(a.cos() * rr, h * (0.55 + 0.4 * ((k * 53 % 10) as f32 / 10.0)), a.sin() * rr);
                b.rod(&PLANT, Vec3::new(0.0, h * 0.2, 0.0), top, 0.012);
                b.cyl(&PLANT, top, hw * 0.28, 0.015, 10);
            }
        }
        "window" => {
            mount = Mount::WallZ;
            b.cube(&TRIM, Vec3::new(-hw, -h / 2.0, 0.0), Vec3::new(-hw + 0.1, h / 2.0, 0.15));
            b.cube(&TRIM, Vec3::new(hw - 0.1, -h / 2.0, 0.0), Vec3::new(hw, h / 2.0, 0.15));
            b.cube(&TRIM, Vec3::new(-hw, -h / 2.0, 0.0), Vec3::new(hw, -h / 2.0 + 0.1, 0.25));
            b.cube(&TRIM, Vec3::new(-hw, h / 2.0 - 0.1, 0.0), Vec3::new(hw, h / 2.0, 0.15));
            b.cube(&TRIM, Vec3::new(-0.03, -h / 2.0, 0.02), Vec3::new(0.03, h / 2.0, 0.1));
            b.screen_z(&Mat::Window, Vec3::new(0.0, 0.0, -0.21), w - 0.2, h - 0.2);
        }
        "door" => {
            mount = Mount::WallZ;
            let m = main_mat(WALNUT, col, mat);
            b.cube(&TRIM, Vec3::new(-hw, -h / 2.0, 0.0), Vec3::new(hw, h / 2.0, 0.06));
            b.cube(&m, Vec3::new(-hw + 0.12, -h / 2.0, 0.06), Vec3::new(hw - 0.12, h / 2.0 - 0.12, 0.16));
            b.cube(&STEEL, Vec3::new(hw - 0.45, -0.3, 0.16), Vec3::new(hw - 0.35, -0.15, 0.22));
        }
        "mirror" => {
            mount = Mount::WallZ;
            b.cube(&STEEL_BLACK, Vec3::new(-hw, -h / 2.0, 0.0), Vec3::new(hw, h / 2.0, 0.05));
            b.screen_z(
                &Mat::Flat { color: [0.85, 0.88, 0.9], metallic: 1.0, roughness: 0.03 },
                Vec3::new(0.0, 0.0, 0.055),
                w - 0.1,
                h - 0.1,
            );
        }
        "art" => {
            mount = Mount::WallZ;
            let frame = main_mat(STEEL_BLACK, col, mat);
            let depth = d.min(0.08);
            b.cube(&frame, Vec3::new(-hw, -h / 2.0, 0.0), Vec3::new(hw, h / 2.0, depth));
            let canvas = match p.image {
                Some(path) => Mat::Picture(picture_key(path)),
                None => flat([0.75, 0.45, 0.25], 0.8),
            };
            // A pale mat board around the picture, like a gallery frame.
            let border = (w.min(h) * 0.07).clamp(0.06, 0.25);
            if p.image.is_some() {
                b.screen_z(&flat([0.86, 0.84, 0.80], 0.9), Vec3::new(0.0, 0.0, depth + 0.002), w - 0.08, h - 0.08);
            }
            b.screen_z(&canvas, Vec3::new(0.0, 0.0, depth + 0.004), w - border * 2.0, h - border * 2.0);
        }
        "poster" => {
            mount = Mount::WallZ;
            let canvas = match p.image {
                Some(path) => Mat::Picture(picture_key(path)),
                None => main_mat(flat([0.80, 0.78, 0.72], 0.9), col, mat),
            };
            b.cube(&flat([0.9, 0.9, 0.88], 0.9), Vec3::new(-hw, -h / 2.0, 0.0), Vec3::new(hw, h / 2.0, d.min(0.03)));
            b.screen_z(&canvas, Vec3::new(0.0, 0.0, d.min(0.03) + 0.002), w, h);
        }
        "photo.frame" => {
            let frame = main_mat(DARK_WOOD, col, mat);
            let t = 0.06;
            // A frame leaning back a little on its stand.
            let q = Quat::from_rotation_x(-0.18);
            let c = Vec3::new(0.0, h / 2.0, 0.0);
            b.obox(&frame, c, Vec3::new(hw, h / 2.0, t / 2.0), q);
            let canvas = match p.image {
                Some(path) => Mat::Picture(picture_key(path)),
                None => flat([0.85, 0.83, 0.78], 0.9),
            };
            let (iw, ih) = (w - 0.12, h - 0.12);
            let corner = |x: f32, y: f32| c + q * Vec3::new(x, y, t / 2.0 + 0.004);
            b.quad_raw(
                &canvas,
                [corner(-iw / 2.0, -ih / 2.0), corner(iw / 2.0, -ih / 2.0), corner(iw / 2.0, ih / 2.0), corner(-iw / 2.0, ih / 2.0)],
                [Vec2::new(0.0, 1.0), Vec2::new(1.0, 1.0), Vec2::new(1.0, 0.0), Vec2::new(0.0, 0.0)],
                false,
            );
            b.rod(&frame, Vec3::new(0.0, h * 0.5, -t), Vec3::new(0.0, 0.02, -hd + 0.02), 0.02);
        }
        "thermostat" => {
            // A round dial on the wall with a dark face.
            mount = Mount::WallZ;
            b.rounded_box(
                &PLASTIC_WHITE,
                Vec3::new(0.0, 0.0, d * 0.5),
                Vec3::new(hw, h * 0.5, d * 0.5),
                Quat::IDENTITY,
                hw.min(h * 0.5) * 0.95,
                false,
            );
            b.rounded_box(
                &PLASTIC_BLACK,
                Vec3::new(0.0, 0.0, d + 0.004),
                Vec3::new(hw * 0.72, h * 0.36, 0.006),
                Quat::IDENTITY,
                hw * 0.7,
                false,
            );
        }
        "lock" => {
            // A deadbolt body with a keypad.
            mount = Mount::WallZ;
            let m = main_mat(STEEL_BLACK, col, mat);
            b.rounded_box(&m, Vec3::new(0.0, 0.0, d * 0.5), Vec3::new(hw, h * 0.5, d * 0.5), Quat::IDENTITY, 0.04, false);
            b.rounded_box(
                &PLASTIC_DARK,
                Vec3::new(0.0, h * 0.08, d + 0.004),
                Vec3::new(hw * 0.7, h * 0.3, 0.006),
                Quat::IDENTITY,
                0.02,
                false,
            );
        }
        "plug" => {
            let m = main_mat(PLASTIC_WHITE, col, mat);
            b.rounded_box(&m, Vec3::new(0.0, h * 0.5, 0.0), Vec3::new(hw, h * 0.5, hd), Quat::IDENTITY, hw.min(hd) * 0.4, false);
            b.rounded_box(&Mat::Hue, Vec3::new(0.0, h * 0.82, hd + 0.003), Vec3::new(0.02, 0.02, 0.004), Quat::IDENTITY, 0.0, false);
        }
        "sensor" => {
            let m = main_mat(PLASTIC_WHITE, col, mat);
            b.cyl(&m, Vec3::ZERO, hw.min(hd), h, 24);
        }
        "custom" => {
            let (lo, hi) = build_parts(&mut b, p.parts, col, mat);
            if hi.y > lo.y {
                surface = Some(hi.y);
            }
        }
        _ => {
            let m = main_mat(flat([0.5, 0.5, 0.52], 0.7), col, mat);
            b.cube(&m, Vec3::new(-hw, 0.0, -hd), Vec3::new(hw, h, hd));
            surface = Some(h);
        }
    }

    Prefab { parts: b.parts, mount, light, surface, label: pretty(kind), screen }
}

// ---- custom objects ---------------------------------------------------------------

/// Most parts one custom object may have.
pub const MAX_PARTS: usize = 160;

fn num(v: &serde_json::Value, k: &str) -> Option<f32> {
    v.get(k).and_then(serde_json::Value::as_f64).map(|x| x as f32).filter(|x| x.is_finite())
}

fn vec3(v: &serde_json::Value, k: &str) -> Option<Vec3> {
    let a = v.get(k)?.as_array()?;
    let g = |i: usize| a.get(i).and_then(serde_json::Value::as_f64).map(|x| x as f32).filter(|x| x.is_finite());
    Some(Vec3::new(g(0)?, g(1)?, g(2)?))
}

/// Builds a custom object from parts. Each part is one of
/// `{"box": {"at":[x,y,z], "size":[w,h,d], "rot":[pitch,yaw,roll], "round":0.1}}`,
/// `{"cyl": {"at":[x,y,z], "r":0.1, "h":1}}`, `{"cone": {"at", "r", "r2", "h"}}`,
/// `{"rod": {"from":[..], "to":[..], "r":0.03}}`, `{"sphere": {"at", "r"}}`,
/// each with optional `color` or `material`. Positions are feet from the
/// object's floor centre (y up, +z toward its front); angles in degrees.
/// Returns the object's bounds.
pub fn build_parts(b: &mut Builder, parts: Option<&serde_json::Value>, color: Option<&str>, material: Option<&str>) -> (Vec3, Vec3) {
    let list = parts.and_then(serde_json::Value::as_array).cloned().unwrap_or_default();
    let mut n = 0;
    for part in list.iter().take(MAX_PARTS) {
        let Some((shape, v)) = part.as_object().and_then(|o| o.iter().find(|(k, _)| !matches!(k.as_str(), "color" | "material"))) else {
            continue;
        };
        let pc = part.get("color").or_else(|| v.get("color")).and_then(serde_json::Value::as_str).or(color);
        let pm = part.get("material").or_else(|| v.get("material")).and_then(serde_json::Value::as_str).or(material);
        let m = main_mat(flat([0.55, 0.55, 0.56], 0.6), pc, pm);
        let clampv = |x: Vec3| x.clamp(Vec3::splat(-30.0), Vec3::splat(30.0));
        let at = clampv(vec3(v, "at").unwrap_or(Vec3::ZERO));
        match shape.as_str() {
            "box" => {
                let size = vec3(v, "size").unwrap_or(Vec3::splat(0.5)).abs().clamp(Vec3::splat(0.005), Vec3::splat(30.0));
                let r = vec3(v, "rot").unwrap_or(Vec3::ZERO) * (std::f32::consts::PI / 180.0);
                let q = Quat::from_euler(glam::EulerRot::YXZ, r.y, r.x, r.z);
                // `round`: corner radius in feet (cushions, vehicle bodies, pebbles).
                let round = num(v, "round").map_or(bevel_for(size / 2.0), |x| x.max(0.0));
                b.rounded_box(&m, at, size / 2.0, q, round, false);
            }
            "cyl" | "cylinder" | "cone" => {
                let r = num(v, "r").unwrap_or(0.2).clamp(0.002, 15.0);
                let r2 = if shape == "cone" { num(v, "r2").unwrap_or(0.0).clamp(0.0, 15.0) } else { r };
                let h = num(v, "h").unwrap_or(0.5).clamp(0.005, 30.0);
                b.cone(&m, at, r, r2, h, 24);
            }
            "rod" | "tube" => {
                let a = clampv(vec3(v, "from").unwrap_or(at));
                let z = clampv(vec3(v, "to").unwrap_or(a + Vec3::Y));
                let r = num(v, "r").unwrap_or(0.03).clamp(0.002, 5.0);
                b.rod(&m, a, z, r);
            }
            "sphere" | "ball" => {
                let r = num(v, "r").unwrap_or(0.2).clamp(0.002, 15.0);
                b.sphere(&m, at, r, 20, 12);
            }
            _ => continue,
        }
        n += 1;
    }
    if n == 0 {
        // Nothing usable: a placeholder block, so the object is still visible.
        let m = main_mat(flat([0.55, 0.55, 0.56], 0.6), color, material);
        b.cube(&m, Vec3::new(-0.5, 0.0, -0.5), Vec3::new(0.5, 1.0, 0.5));
    }
    bounds(&b.parts)
}

// ---- the user's real monitors --------------------------------------------------

/// A monitor as the desk sees it: physical size plus its place on the
/// Windows desktop (pixels), which decides the arrangement.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayShape {
    pub w_ft: f32,
    pub h_ft: f32,
    pub x: i32,
    pub y: i32,
    pub w_px: i32,
    pub h_px: i32,
    pub primary: bool,
}

static DISPLAYS: RwLock<Vec<DisplayShape>> = RwLock::new(Vec::new());

pub fn set_displays(v: Vec<DisplayShape>) {
    if let Ok(mut d) = DISPLAYS.write() {
        *d = v;
    }
}

pub fn displays() -> Vec<DisplayShape> {
    DISPLAYS.read().map(|d| d.clone()).unwrap_or_default()
}

/// One monitor placed on the desk (local space: pivot on the desk top, the
/// user sits toward +z).
#[derive(Clone, Copy, Debug)]
pub struct PlacedScreen {
    pub index: usize,
    pub center: Vec3,
    pub yaw: f32,
    pub w: f32,
    pub h: f32,
    /// On an arm above (or below) another monitor rather than a desk stand.
    pub stacked: bool,
}

/// Height of a stand: screen bottoms sit this far above the desk.
const STAND: f32 = 0.38;
/// Side monitors turn this much toward the chair.
const TOE: f32 = 0.38;
const GAP: f32 = 0.04;

/// Arranges monitors the way Windows has them: a row of side-by-side screens
/// that wraps toward the user, with any monitor above (or below) the row
/// stacked over the one it overlaps most.
pub fn arrange(displays: &[DisplayShape]) -> Vec<PlacedScreen> {
    if displays.is_empty() {
        return vec![PlacedScreen {
            index: usize::MAX,
            center: Vec3::new(0.0, STAND + 0.56, 0.0),
            yaw: 0.0,
            w: 1.96,
            h: 1.12,
            stacked: false,
        }];
    }
    let area = |d: &DisplayShape| d.w_ft * d.h_ft;
    let anchor = displays
        .iter()
        .position(|d| d.primary)
        .unwrap_or_else(|| (0..displays.len()).max_by(|&a, &b| area(&displays[a]).total_cmp(&area(&displays[b]))).unwrap_or(0));
    let a = &displays[anchor];
    let overlap_y = |d: &DisplayShape| (d.y + d.h_px).min(a.y + a.h_px) - d.y.max(a.y);
    let in_row = |d: &DisplayShape| overlap_y(d) as f32 > 0.3 * d.h_px.min(a.h_px) as f32;
    let mut row: Vec<usize> = (0..displays.len()).filter(|&i| i == anchor || in_row(&displays[i])).collect();
    row.sort_by_key(|&i| displays[i].x * 2 + displays[i].w_px);
    let pos = row.iter().position(|&i| i == anchor).unwrap_or(0);

    let mut placed: Vec<Option<PlacedScreen>> = vec![None; displays.len()];
    let screen = |i: usize, inner: Vec3, yaw: f32, dir: f32| {
        let d = &displays[i];
        let q = Quat::from_rotation_y(yaw);
        let center = inner + q * Vec3::new(dir * d.w_ft / 2.0, 0.0, 0.0);
        PlacedScreen { index: i, center: Vec3::new(center.x, STAND + d.h_ft / 2.0, center.z), yaw, w: d.w_ft, h: d.h_ft, stacked: false }
    };
    placed[anchor] = Some(PlacedScreen {
        index: anchor,
        center: Vec3::new(0.0, STAND + a.h_ft / 2.0, 0.0),
        yaw: 0.0,
        w: a.w_ft,
        h: a.h_ft,
        stacked: false,
    });
    // Walk outward from the anchor on each side; every step turns a bit more
    // toward the chair, hinged on the neighbour's outer edge.
    for (side, dir) in [(1i32, 1.0f32), (-1, -1.0)] {
        let mut edge = Vec3::new(dir * a.w_ft / 2.0, 0.0, 0.0);
        let mut yaw = 0.0f32;
        let mut k = pos as i32 + side;
        while k >= 0 && (k as usize) < row.len() {
            let i = row[k as usize];
            yaw -= dir * TOE;
            let q = Quat::from_rotation_y(yaw);
            let inner = edge + q * Vec3::new(dir * GAP, 0.0, 0.0);
            let s = screen(i, inner, yaw, dir);
            edge = inner + q * Vec3::new(dir * displays[i].w_ft, 0.0, 0.0);
            placed[i] = Some(s);
            k += side;
        }
    }
    // Stacked monitors: over (or under) the row monitor they overlap most.
    for i in 0..displays.len() {
        if placed[i].is_some() {
            continue;
        }
        let d = &displays[i];
        let x_overlap = |j: usize| {
            let o = &displays[j];
            (d.x + d.w_px).min(o.x + o.w_px) - d.x.max(o.x)
        };
        let base = row.iter().copied().max_by_key(|&j| x_overlap(j)).unwrap_or(anchor);
        let b = placed[base].unwrap();
        let o = &displays[base];
        let px_to_ft = b.w / o.w_px.max(1) as f32;
        let dx = ((d.x as f32 + d.w_px as f32 / 2.0) - (o.x as f32 + o.w_px as f32 / 2.0)) * px_to_ft;
        let above = d.y + d.h_px <= o.y + o.h_px / 2;
        let q = Quat::from_rotation_y(b.yaw);
        let mut c = b.center + q * Vec3::new(dx, 0.0, -0.06);
        c.y = if above {
            b.center.y + b.h / 2.0 + 0.12 + d.h_ft / 2.0
        } else {
            (b.center.y - b.h / 2.0 - 0.12 - d.h_ft / 2.0).max(d.h_ft / 2.0 + 0.05)
        };
        placed[i] = Some(PlacedScreen { index: i, center: c, yaw: b.yaw, w: d.w_ft, h: d.h_ft, stacked: true });
    }
    // Centre the whole array on the pivot.
    let all: Vec<PlacedScreen> = placed.into_iter().flatten().collect();
    let (lo, hi) = all.iter().fold((f32::MAX, f32::MIN), |(lo, hi), s| {
        let q = Quat::from_rotation_y(s.yaw);
        let l = (s.center + q * Vec3::new(-s.w / 2.0, 0.0, 0.0)).x;
        let r = (s.center + q * Vec3::new(s.w / 2.0, 0.0, 0.0)).x;
        (lo.min(l.min(r)), hi.max(l.max(r)))
    });
    let mid = (lo + hi) / 2.0;
    let zmax = all.iter().map(|s| s.center.z).fold(f32::MIN, f32::max);
    all.into_iter()
        .map(|mut s| {
            s.center.x -= mid;
            s.center.z -= zmax * 0.5;
            s
        })
        .collect()
}

fn build_monitor_array(b: &mut Builder, displays: &[DisplayShape]) {
    let screens = arrange(displays);
    for s in &screens {
        let q = Quat::from_rotation_y(s.yaw);
        let at = |v: Vec3| s.center + q * v;
        // Bezel and back.
        b.obox(&PLASTIC_BLACK, at(Vec3::new(0.0, 0.0, -0.045)), Vec3::new(s.w / 2.0 + 0.03, s.h / 2.0 + 0.03, 0.04), q);
        // The picture: live when this monitor is being mirrored.
        let mat = if s.index == usize::MAX { Mat::Screen("Monitor Screen") } else { Mat::Live(format!("display:{}", s.index)) };
        let (hw, hh) = (s.w / 2.0, s.h / 2.0);
        b.quad_raw(
            &mat,
            [at(Vec3::new(-hw, -hh, 0.004)), at(Vec3::new(hw, -hh, 0.004)), at(Vec3::new(hw, hh, 0.004)), at(Vec3::new(-hw, hh, 0.004))],
            [Vec2::new(0.0, 1.0), Vec2::new(1.0, 1.0), Vec2::new(1.0, 0.0), Vec2::new(0.0, 0.0)],
            false,
        );
        if s.stacked {
            // A slim arm down behind the screen.
            let top = at(Vec3::new(0.0, -s.h / 2.0, -0.1));
            b.rod(&STEEL_BLACK, top, Vec3::new(top.x, 0.02, top.z - 0.1), 0.035);
        } else {
            // Neck and foot.
            let neck = at(Vec3::new(0.0, 0.0, -0.16));
            b.obox(
                &STEEL_BLACK,
                Vec3::new(neck.x, (s.center.y - s.h * 0.2) / 2.0, neck.z),
                Vec3::new(0.06, (s.center.y - s.h * 0.2) / 2.0, 0.04),
                q,
            );
            b.obox(&STEEL_BLACK, Vec3::new(neck.x, 0.017, neck.z + 0.04), Vec3::new(0.32, 0.017, 0.22), q);
        }
    }
}

/// A window opening in a wall, in feet: `u` along the wall (z on the side
/// walls, x on the back and front), `v` up it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opening {
    pub wall: Wall,
    pub u: [f32; 2],
    pub v: [f32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wall {
    Left,
    Right,
    Back,
    Front,
}

/// The rectangles of a wall (`len` by `h`) that remain around its openings:
/// one column per span between opening edges, split around what crosses it.
pub fn wall_panels(len: f32, h: f32, holes: &[([f32; 2], [f32; 2])]) -> Vec<([f32; 2], [f32; 2])> {
    let mut edges = vec![0.0, len];
    for (u, _) in holes {
        edges.extend_from_slice(&[u[0].clamp(0.0, len), u[1].clamp(0.0, len)]);
    }
    edges.sort_by(f32::total_cmp);
    edges.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    let mut panels = Vec::new();
    for span in edges.windows(2) {
        let mid = (span[0] + span[1]) * 0.5;
        let mut crossing: Vec<[f32; 2]> = holes.iter().filter(|(u, _)| u[0] <= mid && mid <= u[1]).map(|(_, v)| *v).collect();
        crossing.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut y = 0.0;
        for v in crossing {
            if v[0] > y {
                panels.push(([span[0], span[1]], [y, v[0].min(h)]));
            }
            y = y.max(v[1]);
        }
        if y < h {
            panels.push(([span[0], span[1]], [y, h]));
        }
    }
    panels
}

/// One solid piece of a pitched end wall: a column `z` wide, from `bottom` up to
/// a top that may slope from `top[0]` to `top[1]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GablePanel {
    pub z: [f32; 2],
    pub bottom: f32,
    pub top: [f32; 2],
}

/// The solid pieces of a side wall under a roof profile, around its openings.
pub fn gable_panels(zs: &[f32], roof_y: impl Fn(f32) -> f32, holes: &[([f32; 2], [f32; 2])]) -> Vec<GablePanel> {
    let d = zs.last().copied().unwrap_or(0.0);
    let mut edges = zs.to_vec();
    for (u, v) in holes {
        edges.extend_from_slice(&[u[0].clamp(0.0, d), u[1].clamp(0.0, d)]);
        // Also split where the opening's sill or head meets the sloping roof,
        // so within a column the roof is wholly above or below each of them.
        for pair in zs.windows(2) {
            let (a, b) = (roof_y(pair[0]), roof_y(pair[1]));
            for h in *v {
                if (a - h) * (b - h) < 0.0 {
                    edges.push(pair[0] + (h - a) / (b - a) * (pair[1] - pair[0]));
                }
            }
        }
    }
    edges.sort_by(f32::total_cmp);
    edges.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    let mut panels = Vec::new();
    for span in edges.windows(2) {
        let (z0, z1) = (span[0], span[1]);
        let mid = (z0 + z1) * 0.5;
        let top = [roof_y(z0), roof_y(z1)];
        let mut crossing: Vec<[f32; 2]> = holes.iter().filter(|(u, _)| u[0] <= mid && mid <= u[1]).map(|(_, v)| *v).collect();
        crossing.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut y = 0.0f32;
        for v in crossing {
            if v[0] > y {
                panels.push(GablePanel { z: [z0, z1], bottom: y, top: [v[0].min(top[0]), v[0].min(top[1])] });
            }
            y = y.max(v[1]);
        }
        if y < top[0].max(top[1]) {
            panels.push(GablePanel { z: [z0, z1], bottom: y, top });
        }
    }
    panels
}

/// Room shell for a custom home: floor, four walls (right/front walls and the
/// ceiling are cutaway so the dollhouse view stays open), baseboards. Walls of
/// a flat-roofed room are open at `openings`, so the sun comes in through them.
pub fn room_shell(room: &crate::home::Room, openings: &[Opening]) -> Vec<Part> {
    let (w, d, h) = (room.w, room.d, room.h);
    let roof = room.roof_kind();
    let peak = room.peak();
    let mut b = Builder::default();
    let wall = material_named(&room.walls).unwrap_or_else(|| flat(parse_color(&room.walls).unwrap_or([0.80, 0.78, 0.74]), 0.9));
    let fl = material_named(&room.floor).unwrap_or(OAK);
    let t = 0.22;
    b.cube_flat(&fl, Vec3::new(0.0, -0.1, 0.0), Vec3::new(w, 0.0, d), false);
    b.cube_flat(&PLASTIC_DARK, Vec3::new(-t, -0.3, -t), Vec3::new(w + t, -0.1, d + t), false);
    b.cube_flat(&TRIM, Vec3::new(0.0, 0.0, 0.0), Vec3::new(w, 0.28, 0.055), false);
    b.cube_flat(&TRIM, Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.055, 0.28, d), false);
    if roof == Roof::Flat {
        for (side, len) in [(Wall::Back, w), (Wall::Left, d), (Wall::Right, d), (Wall::Front, w)] {
            let holes: Vec<_> = openings.iter().filter(|o| o.wall == side).map(|o| (o.u, o.v)).collect();
            for ([u0, u1], [v0, v1]) in wall_panels(len, h, &holes) {
                let (lo, hi, cut) = match side {
                    Wall::Back => (Vec3::new(u0, v0, -t), Vec3::new(u1, v1, 0.0), false),
                    Wall::Left => (Vec3::new(-t, v0, u0), Vec3::new(0.0, v1, u1), false),
                    Wall::Right => (Vec3::new(w, v0, u0), Vec3::new(w + t, v1, u1), true),
                    Wall::Front => (Vec3::new(u0, v0, d), Vec3::new(u1, v1, d + t), true),
                };
                b.cube_flat(&wall, lo, hi, cut);
            }
        }
        b.cube_flat(&CEILING, Vec3::new(0.0, h, 0.0), Vec3::new(w, h + 0.18, d), true);
        return b.parts;
    }
    // Profile across the depth; the ridge runs along x.
    let y = |z: f32| roof.y(h, peak, d, z);
    let zs: Vec<f32> = match roof {
        Roof::Gable => vec![0.0, d * 0.5, d],
        Roof::Shed => vec![0.0, d],
        _ => (0..=28).map(|i| d * i as f32 / 28.0).collect(),
    };
    let s = 0.3;
    // Back wall up to the ceiling line.
    let holes_in = |side: Wall| openings.iter().filter(|o| o.wall == side).map(|o| (o.u, o.v)).collect::<Vec<_>>();
    for ([u0, u1], [v0, v1]) in wall_panels(w, y(0.0), &holes_in(Wall::Back)) {
        b.cube_flat(&wall, Vec3::new(u0, v0, -t), Vec3::new(u1, v1, 0.0), false);
    }
    // Gable ends: left stays, right is cut away with the dollhouse view.
    for (side, x_in, x_out, cut) in [(Wall::Left, 0.0, -t, false), (Wall::Right, w, w + t, true)] {
        let inward = if x_in == 0.0 { 1.0 } else { -1.0 };
        for panel in gable_panels(&zs, y, &holes_in(side)) {
            let [z0, z1] = panel.z;
            let [y0, y1] = panel.top;
            let bottom = panel.bottom;
            for (x, facing) in [(x_in, inward), (x_out, -inward)] {
                let mut p = [Vec3::new(x, bottom, z1), Vec3::new(x, bottom, z0), Vec3::new(x, y0, z0), Vec3::new(x, y1, z1)];
                let mut uv =
                    [Vec2::new(z1 * s, bottom * s), Vec2::new(z0 * s, bottom * s), Vec2::new(z0 * s, y0 * s), Vec2::new(z1 * s, y1 * s)];
                if facing < 0.0 {
                    p.swap(0, 1);
                    p.swap(2, 3);
                    uv.swap(0, 1);
                    uv.swap(2, 3);
                }
                b.quad_raw(&wall, p, uv, cut);
            }
            // Top and bottom, then both sides: these are the reveals of an opening.
            b.quad2(&wall, [Vec3::new(x_in, y0, z0), Vec3::new(x_out, y0, z0), Vec3::new(x_out, y1, z1), Vec3::new(x_in, y1, z1)], cut);
            b.quad2(
                &wall,
                [Vec3::new(x_in, bottom, z0), Vec3::new(x_out, bottom, z0), Vec3::new(x_out, bottom, z1), Vec3::new(x_in, bottom, z1)],
                cut,
            );
            for (z, top) in [(z0, y0), (z1, y1)] {
                b.quad2(
                    &wall,
                    [Vec3::new(x_in, bottom, z), Vec3::new(x_out, bottom, z), Vec3::new(x_out, top, z), Vec3::new(x_in, top, z)],
                    cut,
                );
            }
        }
    }
    // The ceiling itself: insulation for foil walls, painted otherwise.
    let under = if room.walls.trim().eq_ignore_ascii_case("foil") { FOIL } else { CEILING };
    let top = flat([0.10, 0.105, 0.11], 0.8);
    let (xa, xb) = (-t, w + t);
    let mut arc = 0.0;
    for pair in zs.windows(2) {
        let (z0, z1) = (pair[0], pair[1]);
        let (y0, y1) = (y(z0), y(z1));
        let len = Vec2::new(z1 - z0, y1 - y0).length();
        let uv = [
            Vec2::new(xa * s, arc * s),
            Vec2::new(xb * s, arc * s),
            Vec2::new(xb * s, (arc + len) * s),
            Vec2::new(xa * s, (arc + len) * s),
        ];
        arc += len;
        // Underside faces down; the roof deck above faces up.
        b.quad_raw(&under, [Vec3::new(xa, y0, z0), Vec3::new(xb, y0, z0), Vec3::new(xb, y1, z1), Vec3::new(xa, y1, z1)], uv, true);
        let lift = 0.18;
        b.quad_raw(
            &top,
            [Vec3::new(xa, y1 + lift, z1), Vec3::new(xb, y1 + lift, z1), Vec3::new(xb, y0 + lift, z0), Vec3::new(xa, y0 + lift, z0)],
            uv,
            true,
        );
    }
    b.parts
}

pub fn pretty(kind: &str) -> String {
    let base = match kind {
        "bed.twin" => "Twin bed",
        "bed.full" => "Full bed",
        "bed.queen" => "Queen bed",
        "bed.king" => "King bed",
        "table.coffee" => "Coffee table",
        "table.side" => "Side table",
        "chair.office" => "Office chair",
        "fridge.mini" => "Mini fridge",
        "tv.stand" => "TV",
        "smart_display" => "Smart display",
        "lamp.floor" => "Floor lamp",
        "lamp.desk" => "Desk lamp",
        "lamp.table" => "Table lamp",
        "thermostat" => "Thermostat",
        "lock" => "Lock",
        "plug" => "Smart plug",
        "sensor" => "Sensor",
        "light.ceiling" => "Ceiling light",
        "light.strip" => "LED strip",
        "plant.small" => "Small plant",
        "pc" => "PC",
        "tv" => "TV",
        _ => "",
    };
    if !base.is_empty() {
        return base.to_string();
    }
    let mut s = kind.replace(['.', '_'], " ");
    if let Some(c) = s.get_mut(0..1) {
        c.make_ascii_uppercase();
    }
    s
}

/// Local-space bounds of a prefab's geometry.
pub fn bounds(parts: &[Part]) -> (Vec3, Vec3) {
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for p in parts {
        for v in &p.vertices {
            let q = Vec3::from_array(v.pos);
            lo = lo.min(q);
            hi = hi.max(q);
        }
    }
    if !lo.is_finite() {
        return (Vec3::ZERO, Vec3::ZERO);
    }
    (lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_boxes_stay_inside_their_bounds_and_are_smooth() {
        let half = Vec3::new(1.0, 0.5, 0.25);
        let r = 0.1;
        let q = Quat::from_rotation_y(0.7);
        let c = Vec3::new(2.0, 1.0, -3.0);
        let mut b = Builder::default();
        b.rounded_box(&flat([0.5; 3], 0.5), c, half, q, r, false);
        let part = &b.parts[0];
        let inner = half - Vec3::splat(r);
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for v in &part.vertices {
            let local = q.inverse() * (Vec3::from_array(v.pos) - c);
            lo = lo.min(local);
            hi = hi.max(local);
            // Every vertex sits exactly on the rounded surface...
            let core = local.clamp(-inner, inner);
            assert!(((local - core).length() - r).abs() < 1e-4, "{local:?}");
            // ...with a unit normal pointing away from the core.
            let n = q.inverse() * Vec3::from_array(v.normal);
            assert!((n.length() - 1.0).abs() < 1e-4);
            assert!(n.dot(local - core) > 0.0);
        }
        assert!((lo + half).abs().max_element() < 1e-4 && (hi - half).abs().max_element() < 1e-4);
        assert_eq!(part.indices.len() % 3, 0);
        assert!(part.indices.iter().all(|&i| (i as usize) < part.vertices.len()));

        // r = 0 is the plain 24-vertex box with face normals.
        let mut b = Builder::default();
        b.rounded_box(&flat([0.5; 3], 0.5), Vec3::ZERO, half, Quat::IDENTITY, 0.0, false);
        assert_eq!(b.parts[0].vertices.len(), 24);
        assert_eq!(b.parts[0].indices.len(), 36);
    }

    #[test]
    fn thin_boards_get_a_gentle_bevel() {
        assert!((bevel_for(Vec3::new(2.0, 0.5, 1.0)) - 0.02).abs() < 1e-6);
        assert!(bevel_for(Vec3::new(2.0, 0.01, 1.0)) < 0.004);
    }
}
