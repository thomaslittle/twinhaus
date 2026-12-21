//! Builds GPU-ready meshes and draw records for a home.
//!
//! The shipped GLB (authored in Blender) is parsed once into a [`Library`]:
//! its PBR materials and textures, and the sample room's meshes.  [`build`]
//! then assembles a scene from a compiled home — template entities from the
//! library, prefab items generated in `prefabs.rs`, and a procedural room
//! shell — in a few milliseconds, so agent edits appear immediately.  Every
//! entity owns its geometry in local space around its pivot and is positioned
//! by a per-entity model matrix.  Primitives sharing an entity + material are
//! merged.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use glam::{Mat3, Mat4, Vec2, Vec3};
use serde_json::Value;

use crate::home::Compiled;
use crate::prefabs::Mat;

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub uv: [f32; 2],
}

#[derive(Clone, Copy, Debug)]
pub struct UvTransform {
    pub offset: [f32; 2],
    pub scale: [f32; 2],
    pub rotation: f32,
}

impl Default for UvTransform {
    fn default() -> Self {
        Self { offset: [0.0; 2], scale: [1.0; 2], rotation: 0.0 }
    }
}

#[derive(Clone, Debug)]
pub struct MaterialDef {
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: [f32; 3],
    pub emissive_strength: f32,
    pub normal_scale: f32,
    pub occlusion_strength: f32,
    pub alpha_mode: u8, // 0 opaque, 1 blend, 2 mask
    pub alpha_cutoff: f32,
    pub double_sided: bool,
    pub base_image: Option<usize>,
    pub normal_image: Option<usize>,
    pub emissive_image: Option<usize>,
    pub occlusion_image: Option<usize>,
    /// glTF metallic-roughness map: G scales roughness, B scales metalness.
    pub metal_rough_image: Option<usize>,
    pub uv: UvTransform,
    pub hue: Option<String>,
    /// Live image source ("tv", "display:0", ...): while frames arrive, they
    /// replace the emissive image.
    pub live: Option<String>,
    /// Picture texture key: replaces the base colour image when loaded.
    pub picture: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DrawDef {
    pub index_start: u32,
    pub index_count: u32,
    pub material: usize,
    /// Index into `SceneData::entities`.
    pub entity: usize,
    pub cutaway: bool,
    /// Bounds in the entity's local (pivot-relative) space.
    pub aabb_min: Vec3,
    pub aabb_max: Vec3,
    pub alpha_blend: bool,
    pub double_sided: bool,
}

/// A group of draws that moves as one.  The first `SceneMeta::entities.len()`
/// entries match the metadata order exactly; architecture and anything the
/// metadata does not list follow as static entities with a zero pivot.
#[derive(Clone, Debug)]
pub struct EntityDef {
    pub name: String,
    pub pivot: Vec3,
    pub aabb_min: Vec3,
    pub aabb_max: Vec3,
    pub draws: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct ImageDef {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct SceneData {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub materials: Vec<MaterialDef>,
    pub draws: Vec<DrawDef>,
    pub entities: Vec<EntityDef>,
}

impl SceneData {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }
}

#[derive(Clone)]
struct RawPrim {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    material: usize,
    entity: String,
    cutaway: bool,
    alpha_blend: bool,
    double_sided: bool,
}

/// The shipped GLB, parsed once: material library, textures and the sample
/// room's meshes (world space, tagged with their entity).
pub struct Library {
    pub materials: Vec<MaterialDef>,
    pub material_names: Vec<String>,
    prims: Vec<RawPrim>,
}

/// Every texture image the renderer may be asked to show, from any source: the
/// shipped GLB and the material library. Grow-only, so an index stays valid for
/// the life of the process; the renderer uploads each (image, kind) the first
/// time a scene uses it.
static IMAGES: std::sync::RwLock<Vec<std::sync::Arc<ImageDef>>> = std::sync::RwLock::new(Vec::new());

/// Adds an image to the store and returns its index.
pub fn add_image(img: ImageDef) -> usize {
    let mut all = IMAGES.write().unwrap_or_else(|e| e.into_inner());
    all.push(std::sync::Arc::new(img));
    all.len() - 1
}

/// An image from the store.
pub fn image(index: usize) -> Option<std::sync::Arc<ImageDef>> {
    IMAGES.read().unwrap_or_else(|e| e.into_inner()).get(index).cloned()
}

pub fn load_library(dir: &Path) -> Result<Library> {
    let path = dir.join("sample_home.glb");
    let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let (doc, buffers, images) = gltf::import_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?;

    // Image -> store index; texture index -> store index.
    let stored: Vec<usize> = images.iter().map(|i| add_image(convert_image(i))).collect();
    let texture_image: Vec<usize> = doc.textures().map(|t| stored[t.source().index()]).collect();

    let mut materials: Vec<MaterialDef> = doc.materials().map(|m| convert_material(&m, &texture_image)).collect();
    let mut material_names: Vec<String> = doc.materials().map(|m| m.name().unwrap_or("").to_string()).collect();
    if materials.is_empty() {
        materials.push(default_material());
        material_names.push("default".into());
    }

    let mut prims = Vec::new();
    let roots: Vec<gltf::Node<'_>> = match doc.default_scene() {
        Some(scene) => scene.nodes().collect(),
        None => doc.nodes().collect(),
    };
    for node in roots {
        walk(node, Mat4::IDENTITY, &buffers, &materials, &mut prims)?;
    }
    Ok(Library { materials, material_names, prims })
}

/// Assembles the scene for a compiled home.  Entity order matches
/// `compiled.meta.entities`; architecture (template room or procedural shell)
/// follows as static entities.
pub fn build(lib: &Library, compiled: &Compiled, with_template: bool) -> SceneData {
    build_pieces(lib, &[Piece { compiled, template: with_template, offset: Vec3::ZERO, prefix: String::new() }])
}

/// One room placed in a multi-room scene (the whole-house view).
pub struct Piece<'a> {
    pub compiled: &'a Compiled,
    pub template: bool,
    pub offset: Vec3,
    /// Prefix that keeps entity names unique across rooms ("r2/").
    pub prefix: String,
}

/// Assembles several rooms into one scene, each moved by its offset.  Entity
/// order is every piece's meta entities in turn, then architecture.
pub fn build_pieces(lib: &Library, pieces: &[Piece]) -> SceneData {
    let mut materials = lib.materials.clone();
    // Every TV screen mirrors the real TV once it is connected.
    if let Some(i) = lib.material_names.iter().position(|n| n == "TV Screen") {
        materials[i].live = Some("tv".into());
    }
    let mut extra: HashMap<String, usize> = HashMap::new();
    let mut resolve = |mat: &Mat, materials: &mut Vec<MaterialDef>| -> usize {
        let key = mat.key();
        if let Some(&i) = extra.get(&key) {
            return i;
        }
        let index = match mat {
            Mat::Named(name, fallback) => match lib.material_names.iter().position(|n| n == name) {
                Some(i) => i,
                None => {
                    let m = crate::materials::material(name).unwrap_or_else(|| {
                        let mut m = default_material();
                        m.base_color = [fallback[0], fallback[1], fallback[2], 1.0];
                        m
                    });
                    materials.push(m);
                    materials.len() - 1
                }
            },
            Mat::Tinted(name, tint) => {
                let mut m = crate::materials::material(name).unwrap_or_else(default_material);
                m.base_color = [tint[0], tint[1], tint[2], m.base_color[3]];
                materials.push(m);
                materials.len() - 1
            }
            Mat::Picture(key) => {
                let mut m = default_material();
                m.base_color = [1.0, 1.0, 1.0, 1.0];
                m.roughness = 0.55;
                m.picture = Some(key.clone());
                materials.push(m);
                materials.len() - 1
            }
            Mat::Live(key) => {
                // A copy of the authored monitor screen, fed by a live source.
                let mut m =
                    lib.material_names.iter().position(|n| n == "Monitor Screen").map(|i| lib.materials[i].clone()).unwrap_or_else(|| {
                        let mut m = default_material();
                        m.base_color = [0.01, 0.01, 0.012, 1.0];
                        m.roughness = 0.15;
                        m.emissive = [0.35, 0.45, 0.65];
                        m.emissive_strength = 1.0;
                        m
                    });
                m.live = Some(key.clone());
                materials.push(m);
                materials.len() - 1
            }
            Mat::Screen(name) => lib.material_names.iter().position(|n| n == name).unwrap_or_else(|| {
                let mut m = default_material();
                m.base_color = [0.01, 0.01, 0.012, 1.0];
                m.roughness = 0.15;
                m.emissive = [0.35, 0.45, 0.65];
                materials.push(m);
                materials.len() - 1
            }),
            Mat::Flat { color, metallic, roughness } => {
                let mut m = default_material();
                m.base_color = [color[0], color[1], color[2], 1.0];
                m.metallic = *metallic;
                m.roughness = *roughness;
                materials.push(m);
                materials.len() - 1
            }
            Mat::Window => {
                let mut m = default_material();
                m.base_color = [0.0, 0.0, 0.0, 1.0];
                m.roughness = 1.0;
                m.emissive = [1.0, 1.0, 1.0];
                // Below -1.5 the shader draws the sky instead of a Hue colour.
                m.emissive_strength = -2.0;
                m.alpha_mode = 1;
                m.double_sided = true;
                materials.push(m);
                materials.len() - 1
            }
            Mat::Hue => {
                let mut m = default_material();
                m.base_color = [0.02, 0.02, 0.02, 1.0];
                m.roughness = 0.4;
                m.emissive = [1.0, 1.0, 1.0];
                m.emissive_strength = 1.0;
                m.hue = Some("*".into());
                materials.push(m);
                materials.len() - 1
            }
        };
        extra.insert(key, index);
        index
    };

    let mut entities: Vec<EntityDef> = pieces
        .iter()
        .flat_map(|p| {
            p.compiled.meta.entities.iter().map(move |e| EntityDef {
                name: format!("{}{}", p.prefix, e.name),
                pivot: e.pivot + p.offset,
                aabb_min: Vec3::splat(f32::INFINITY),
                aabb_max: Vec3::splat(f32::NEG_INFINITY),
                draws: Vec::new(),
            })
        })
        .collect();

    let shift = |vs: &[Vertex], d: Vec3| -> Vec<Vertex> {
        vs.iter().map(|v| Vertex { pos: (Vec3::from_array(v.pos) + d).to_array(), ..*v }).collect()
    };
    let mut raw: Vec<RawPrim> = Vec::new();
    for piece in pieces {
        let compiled = piece.compiled;
        let (prefix, offset) = (&piece.prefix, piece.offset);
        if piece.template {
            // Template entities the home no longer lists are skipped; the
            // template's architecture ("room") comes along unless a generated
            // shell replaces it.
            for prim in &lib.prims {
                let keep = if prim.entity == "room" { compiled.shell.is_none() } else { compiled.meta.index(&prim.entity).is_some() };
                if keep {
                    let mut p = prim.clone();
                    if !prefix.is_empty() || offset != Vec3::ZERO {
                        p.entity = format!("{prefix}{}", p.entity);
                        p.vertices = shift(&p.vertices, offset);
                    }
                    raw.push(p);
                }
            }
        }
        // Prefab items: geometry is already pivot-relative, so lift it into
        // world space at the pivot; `merge` makes it local again.
        for (i, parts) in compiled.parts.iter().enumerate() {
            let pivot = compiled.meta.entities[i].pivot + offset;
            for part in parts {
                let material = resolve(&part.mat, &mut materials);
                raw.push(RawPrim {
                    vertices: shift(&part.vertices, pivot),
                    indices: part.indices.clone(),
                    material,
                    entity: format!("{prefix}{}", compiled.meta.entities[i].name),
                    cutaway: part.cutaway,
                    // Glass and the window sky blend and show both faces.
                    alpha_blend: materials[material].alpha_mode == 1,
                    double_sided: matches!(part.mat, Mat::Hue) || materials[material].double_sided,
                });
            }
        }
        if let Some(shell) = &compiled.shell {
            for part in shell {
                let material = resolve(&part.mat, &mut materials);
                raw.push(RawPrim {
                    vertices: shift(&part.vertices, offset),
                    indices: part.indices.clone(),
                    material,
                    entity: format!("{prefix}room"),
                    cutaway: part.cutaway,
                    alpha_blend: false,
                    double_sided: false,
                });
            }
        }
    }

    let (vertices, indices, draws) = merge(raw, &mut entities);
    for (i, d) in draws.iter().enumerate() {
        let e = &mut entities[d.entity];
        e.draws.push(i);
        e.aabb_min = e.aabb_min.min(d.aabb_min);
        e.aabb_max = e.aabb_max.max(d.aabb_max);
    }
    for e in &mut entities {
        if e.draws.is_empty() {
            e.aabb_min = Vec3::ZERO;
            e.aabb_max = Vec3::ZERO;
        }
    }
    SceneData { vertices, indices, materials, draws, entities }
}

pub(crate) fn default_material() -> MaterialDef {
    MaterialDef {
        base_color: [0.65, 0.62, 0.56, 1.0],
        metallic: 0.0,
        roughness: 0.6,
        emissive: [0.0; 3],
        emissive_strength: 0.0,
        normal_scale: 1.0,
        occlusion_strength: 0.0,
        alpha_mode: 0,
        alpha_cutoff: 0.5,
        double_sided: false,
        base_image: None,
        normal_image: None,
        emissive_image: None,
        occlusion_image: None,
        metal_rough_image: None,
        uv: UvTransform::default(),
        hue: None,
        live: None,
        picture: None,
    }
}

fn convert_material(m: &gltf::Material<'_>, texture_image: &[usize]) -> MaterialDef {
    let pbr = m.pbr_metallic_roughness();
    let base_tex = pbr.base_color_texture();
    let uv = base_tex
        .as_ref()
        .and_then(|info| info.texture_transform())
        .map(|t| UvTransform { offset: t.offset(), scale: t.scale(), rotation: t.rotation() })
        .unwrap_or_default();
    let normal = m.normal_texture();
    let occlusion = m.occlusion_texture();
    let hue = extras_value(m.extras()).as_ref().and_then(|v| v.get("hue")).and_then(Value::as_str).map(|s| s.to_string());
    let tex = |index: usize| texture_image.get(index).copied();

    MaterialDef {
        base_color: pbr.base_color_factor(),
        metallic: pbr.metallic_factor(),
        roughness: pbr.roughness_factor(),
        emissive: m.emissive_factor(),
        emissive_strength: m.emissive_strength().unwrap_or(1.0),
        normal_scale: normal.as_ref().map(|n| n.scale()).unwrap_or(1.0),
        occlusion_strength: occlusion.as_ref().map(|o| o.strength()).unwrap_or(0.0),
        alpha_mode: match m.alpha_mode() {
            gltf::material::AlphaMode::Opaque => 0,
            gltf::material::AlphaMode::Blend => 1,
            gltf::material::AlphaMode::Mask => 2,
        },
        alpha_cutoff: m.alpha_cutoff().unwrap_or(0.5),
        double_sided: m.double_sided(),
        base_image: base_tex.as_ref().and_then(|i| tex(i.texture().index())),
        normal_image: normal.as_ref().and_then(|n| tex(n.texture().index())),
        emissive_image: m.emissive_texture().and_then(|i| tex(i.texture().index())),
        occlusion_image: occlusion.as_ref().and_then(|o| tex(o.texture().index())),
        metal_rough_image: pbr.metallic_roughness_texture().and_then(|i| tex(i.texture().index())),
        uv,
        hue,
        live: None,
        picture: None,
    }
}

fn walk(
    node: gltf::Node<'_>,
    parent: Mat4,
    buffers: &[gltf::buffer::Data],
    materials: &[MaterialDef],
    out: &mut Vec<RawPrim>,
) -> Result<()> {
    let local = Mat4::from_cols_array_2d(&node.transform().matrix());
    let world = parent * local;

    let extras = extras_value(node.extras());
    let entity = extras
        .as_ref()
        .and_then(|v| v.get("entity"))
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .or_else(|| node.name().map(|n| n.split('.').next().unwrap_or(n).to_string()))
        .unwrap_or_else(|| "room".to_string());
    let cutaway = extras.as_ref().and_then(|v| v.get("cutaway")).and_then(Value::as_bool).unwrap_or(false);

    if let Some(mesh) = node.mesh() {
        for prim in mesh.primitives() {
            if let Some(raw) = convert_prim(&prim, &entity, world, cutaway, buffers, materials)? {
                out.push(raw);
            }
        }
    }
    for child in node.children() {
        walk(child, world, buffers, materials, out)?;
    }
    Ok(())
}

/// Reads one primitive and bakes its node transform: vertices come out in
/// world space and are made pivot-relative in `merge`.
fn convert_prim(
    prim: &gltf::Primitive<'_>,
    entity: &str,
    world: Mat4,
    cutaway: bool,
    buffers: &[gltf::buffer::Data],
    materials: &[MaterialDef],
) -> Result<Option<RawPrim>> {
    let reader = prim.reader(|b| Some(&buffers[b.index()][..]));
    let positions: Vec<[f32; 3]> = match reader.read_positions() {
        Some(p) => p.collect(),
        None => return Ok(None),
    };
    if positions.is_empty() {
        return Ok(None);
    }
    let mut normals: Vec<[f32; 3]> = reader.read_normals().map(|n| n.collect()).unwrap_or_else(|| vec![[0.0; 3]; positions.len()]);
    let uvs: Vec<[f32; 2]> = reader.read_tex_coords(0).map(|t| t.into_f32().collect()).unwrap_or_else(|| vec![[0.0; 2]; positions.len()]);
    let mut tangents: Vec<[f32; 4]> = reader.read_tangents().map(|t| t.collect()).unwrap_or_else(|| vec![[0.0; 4]; positions.len()]);
    let indices: Vec<u32> = reader.read_indices().map(|i| i.into_u32().collect()).unwrap_or_else(|| (0..positions.len() as u32).collect());
    if indices.len() < 3 {
        return Ok(None);
    }
    if normals.iter().all(|n| n[0] == 0.0 && n[1] == 0.0 && n[2] == 0.0) {
        compute_normals(&positions, &indices, &mut normals);
    }
    if tangents.iter().all(|t| t[0] == 0.0 && t[1] == 0.0 && t[2] == 0.0) {
        compute_tangents(&positions, &normals, &uvs, &indices, &mut tangents);
    }

    let normal_mat = Mat3::from_mat4(world).inverse().transpose();
    let tangent_mat = Mat3::from_mat4(world);
    let vertices = (0..positions.len())
        .map(|i| {
            let p = world.transform_point3(Vec3::from_array(positions[i]));
            let n = (normal_mat * Vec3::from_array(normals[i])).normalize_or_zero();
            let t = (tangent_mat * Vec3::new(tangents[i][0], tangents[i][1], tangents[i][2])).normalize_or_zero();
            Vertex {
                pos: p.to_array(),
                normal: n.to_array(),
                tangent: [t.x, t.y, t.z, tangents[i][3]],
                uv: Vec2::from_array(uvs[i]).to_array(),
            }
        })
        .collect();

    let material = prim.material().index().unwrap_or(0).min(materials.len().saturating_sub(1));
    let mat = &materials[material];
    Ok(Some(RawPrim {
        vertices,
        indices,
        material,
        entity: entity.to_string(),
        cutaway,
        alpha_blend: mat.alpha_mode == 1,
        double_sided: mat.double_sided,
    }))
}

/// Groups primitives by (entity, material, render state), moves each group's
/// vertices into its entity's pivot space and concatenates everything into a
/// single vertex/index buffer.  Unlisted (static) entities are appended.
fn merge(raw: Vec<RawPrim>, entities: &mut Vec<EntityDef>) -> (Vec<Vertex>, Vec<u32>, Vec<DrawDef>) {
    struct Group {
        entity: usize,
        material: usize,
        cutaway: bool,
        alpha_blend: bool,
        double_sided: bool,
        vertices: Vec<Vertex>,
        indices: Vec<u32>,
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut index: HashMap<(usize, usize, bool, bool, bool), usize> = HashMap::new();

    for prim in raw {
        let entity = match entities.iter().position(|e| e.name == prim.entity) {
            Some(i) => i,
            None => {
                entities.push(EntityDef {
                    name: prim.entity.clone(),
                    pivot: Vec3::ZERO,
                    aabb_min: Vec3::splat(f32::INFINITY),
                    aabb_max: Vec3::splat(f32::NEG_INFINITY),
                    draws: Vec::new(),
                });
                entities.len() - 1
            }
        };
        let key = (entity, prim.material, prim.cutaway, prim.alpha_blend, prim.double_sided);
        match index.get(&key) {
            Some(&slot) => {
                let g = &mut groups[slot];
                let base = g.vertices.len() as u32;
                g.vertices.extend_from_slice(&prim.vertices);
                g.indices.extend(prim.indices.iter().map(|i| i + base));
            }
            None => {
                index.insert(key, groups.len());
                groups.push(Group {
                    entity,
                    material: prim.material,
                    cutaway: prim.cutaway,
                    alpha_blend: prim.alpha_blend,
                    double_sided: prim.double_sided,
                    vertices: prim.vertices,
                    indices: prim.indices,
                });
            }
        }
    }

    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let mut draws = Vec::new();
    for mut g in groups {
        let pivot = entities[g.entity].pivot;
        let mut aabb_min = Vec3::splat(f32::INFINITY);
        let mut aabb_max = Vec3::splat(f32::NEG_INFINITY);
        for v in &mut g.vertices {
            let p = Vec3::from_array(v.pos) - pivot;
            v.pos = p.to_array();
            aabb_min = aabb_min.min(p);
            aabb_max = aabb_max.max(p);
        }
        // Group indices are group-relative: offset them by the group's first
        // vertex in the shared buffer.
        let vertex_start = vertices.len() as u32;
        let index_start = indices.len() as u32;
        let index_count = g.indices.len() as u32;
        vertices.extend(g.vertices);
        indices.extend(g.indices.iter().map(|i| i + vertex_start));
        draws.push(DrawDef {
            index_start,
            index_count,
            material: g.material,
            entity: g.entity,
            cutaway: g.cutaway,
            aabb_min,
            aabb_max,
            alpha_blend: g.alpha_blend,
            double_sided: g.double_sided,
        });
    }
    (vertices, indices, draws)
}

fn extras_value(extras: &Option<Box<serde_json::value::RawValue>>) -> Option<Value> {
    extras.as_ref().and_then(|raw| serde_json::from_str::<Value>(raw.get()).ok())
}

fn compute_normals(positions: &[[f32; 3]], indices: &[u32], normals: &mut [[f32; 3]]) {
    for tri in indices.as_chunks::<3>().0 {
        let a = Vec3::from_array(positions[tri[0] as usize]);
        let b = Vec3::from_array(positions[tri[1] as usize]);
        let c = Vec3::from_array(positions[tri[2] as usize]);
        let n = (b - a).cross(c - a);
        for &i in tri {
            normals[i as usize] = (Vec3::from_array(normals[i as usize]) + n).to_array();
        }
    }
    for n in normals {
        *n = Vec3::from_array(*n).normalize_or_zero().to_array();
    }
}

fn compute_tangents(positions: &[[f32; 3]], normals: &[[f32; 3]], uvs: &[[f32; 2]], indices: &[u32], tangents: &mut [[f32; 4]]) {
    let mut tan = vec![Vec3::ZERO; positions.len()];
    let mut bitan = vec![Vec3::ZERO; positions.len()];
    for tri in indices.as_chunks::<3>().0 {
        let [i0, i1, i2] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        let p0 = Vec3::from_array(positions[i0]);
        let e1 = Vec3::from_array(positions[i1]) - p0;
        let e2 = Vec3::from_array(positions[i2]) - p0;
        let uv0 = Vec2::from_array(uvs[i0]);
        let d1 = Vec2::from_array(uvs[i1]) - uv0;
        let d2 = Vec2::from_array(uvs[i2]) - uv0;
        let det = d1.x * d2.y - d2.x * d1.y;
        if det.abs() < 1e-8 {
            continue;
        }
        let inv = 1.0 / det;
        let t = (e1 * d2.y - e2 * d1.y) * inv;
        let b = (e2 * d1.x - e1 * d2.x) * inv;
        for i in [i0, i1, i2] {
            tan[i] += t;
            bitan[i] += b;
        }
    }
    for i in 0..positions.len() {
        let n = Vec3::from_array(normals[i]).normalize_or_zero();
        let mut t = tan[i] - n * n.dot(tan[i]);
        if t.length_squared() < 1e-8 {
            let helper = if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
            t = helper.cross(n);
        }
        t = t.normalize_or_zero();
        let w = if n.cross(t).dot(bitan[i]) < 0.0 { -1.0 } else { 1.0 };
        tangents[i] = [t.x, t.y, t.z, w];
    }
}

fn convert_image(img: &gltf::image::Data) -> ImageDef {
    use gltf::image::Format;
    let (w, h) = (img.width, img.height);
    let n = (w * h) as usize;
    let rgba = match img.format {
        Format::R8G8B8A8 => img.pixels.clone(),
        Format::R8G8B8 => img.pixels.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        Format::R8G8 => img.pixels.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[1], 255, 255]).collect(),
        Format::R8 => img.pixels.iter().flat_map(|&p| [p, p, p, 255]).collect(),
        _ => vec![255; n * 4],
    };
    ImageDef { width: w, height: h, rgba: if rgba.len() == n * 4 { rgba } else { vec![255; n * 4] } }
}

/// Casts a world-space ray against the exact meshes the GPU draws, using the
/// live per-entity model matrices.  Static architecture is included, so walls
/// and floor occlude whatever is behind them.  Returns (entity, distance).
pub fn pick(scene: &SceneData, models: &[Mat4], origin: Vec3, dir: Vec3, cutaway: bool) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32)> = None;
    for (ei, entity) in scene.entities.iter().enumerate() {
        if entity.draws.is_empty() {
            continue;
        }
        // Model matrices are rigid (rotation + translation), so ray distances
        // stay comparable across entities in local space.
        let inv = models.get(ei).copied().unwrap_or(Mat4::IDENTITY).inverse();
        let o = inv.transform_point3(origin);
        let d = inv.transform_vector3(dir);
        match ray_aabb(o, d, entity.aabb_min, entity.aabb_max) {
            Some(t) if best.is_none_or(|(_, bt)| t < bt) => {}
            _ => continue,
        }
        for &di in &entity.draws {
            let draw = &scene.draws[di];
            if draw.cutaway && cutaway {
                continue;
            }
            match ray_aabb(o, d, draw.aabb_min, draw.aabb_max) {
                Some(t) if best.is_none_or(|(_, bt)| t < bt) => {}
                _ => continue,
            }
            let start = draw.index_start as usize;
            let end = start + draw.index_count as usize;
            for tri in scene.indices[start..end].as_chunks::<3>().0 {
                let a = Vec3::from_array(scene.vertices[tri[0] as usize].pos);
                let b = Vec3::from_array(scene.vertices[tri[1] as usize].pos);
                let c = Vec3::from_array(scene.vertices[tri[2] as usize].pos);
                if let Some(t) = ray_triangle(o, d, a, b, c) {
                    if best.is_none_or(|(_, bt)| t < bt) {
                        best = Some((ei, t));
                    }
                }
            }
        }
    }
    best
}

/// Slab test; returns the entry distance when the ray hits the box.
pub fn ray_aabb(origin: Vec3, dir: Vec3, min: Vec3, max: Vec3) -> Option<f32> {
    let inv = Vec3::new(
        if dir.x.abs() > 1e-8 { 1.0 / dir.x } else { 1e8 },
        if dir.y.abs() > 1e-8 { 1.0 / dir.y } else { 1e8 },
        if dir.z.abs() > 1e-8 { 1.0 / dir.z } else { 1e8 },
    );
    let t0 = (min - origin) * inv;
    let t1 = (max - origin) * inv;
    let tmin = t0.min(t1).max_element();
    let tmax = t0.max(t1).min_element();
    (tmax >= tmin.max(0.0)).then_some(tmin.max(0.0))
}

fn ray_triangle(origin: Vec3, dir: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let e1 = b - a;
    let e2 = c - a;
    let p = dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-7 {
        return None;
    }
    let inv = 1.0 / det;
    let t = origin - a;
    let u = t.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = t.cross(e1);
    let v = dir.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let dist = e2.dot(q) * inv;
    (dist > 0.0).then_some(dist)
}
