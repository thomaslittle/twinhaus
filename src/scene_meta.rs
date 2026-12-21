//! Entity metadata shared by the renderer and the layout editor.
//!
//! Template entities come from the Blender build (`assets/scene.json`); prefab
//! items are compiled from the home document (`home.rs`) into the same shape:
//! every movable thing has a pivot, a mount (floor / wall / ceiling), bounds, an
//! optional support surface, an optional Hue light and a catalog kind.

use std::path::{Path, PathBuf};
use std::sync::RwLock;

use anyhow::{Context, Result};
use glam::{Mat4, Quat, Vec3};
use serde_json::Value;

/// Current room size in feet (width x, height y, depth z).  Set when a home
/// loads; read by clamping, the camera, the minimap and the shadow fit.
static ROOM: RwLock<[f32; 3]> = RwLock::new([16.0, 8.0, 10.0]);

pub fn set_room(w: f32, h: f32, d: f32) {
    if let Ok(mut r) = ROOM.write() {
        *r = [w, h, d];
    }
}

pub fn room() -> Vec3 {
    ROOM.read().map(|r| Vec3::from_array(*r)).unwrap_or(Vec3::new(16.0, 8.0, 10.0))
}

/// Ceiling shape.  The ridge runs along x (the long axis); the profile spans
/// the depth z, so the left and right walls are the gable ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Roof {
    #[default]
    Flat,
    /// A smooth barrel arc, highest in the middle (sheds, cabins, quonsets).
    Arch,
    /// Two straight slopes meeting at a ridge in the middle.
    Gable,
    /// One slope, highest at the back wall.
    Shed,
}

impl Roof {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "flat" | "" => Roof::Flat,
            "arch" | "arc" | "arched" | "barrel" | "curved" | "round" => Roof::Arch,
            "gable" | "pitched" | "a-frame" | "peaked" => Roof::Gable,
            "shed" | "slope" | "sloped" | "lean-to" | "skillion" | "mono" => Roof::Shed,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Roof::Flat => "flat",
            Roof::Arch => "arch",
            Roof::Gable => "gable",
            Roof::Shed => "shed",
        }
    }

    /// Ceiling height at depth `z` for walls `h` high and a highest point of
    /// `peak` in a room `d` deep.
    pub fn y(self, h: f32, peak: f32, d: f32, z: f32) -> f32 {
        let t = (z / d.max(0.1)).clamp(0.0, 1.0);
        let rise = (peak - h).max(0.0);
        match self {
            Roof::Flat => h,
            Roof::Arch => {
                let half = d.max(0.1) * 0.5;
                if rise <= 1e-3 {
                    h
                } else if rise <= half {
                    // Circular segment through both wall tops and the peak.
                    let r = (half * half + rise * rise) / (2.0 * rise);
                    let x = z.clamp(0.0, d) - half;
                    h + (r * r - x * x).max(0.0).sqrt() - (r - rise)
                } else {
                    // Taller than a half circle: elliptical barrel.
                    h + rise * 2.0 * (t * (1.0 - t)).sqrt()
                }
            }
            Roof::Gable => h + rise * (1.0 - (2.0 * t - 1.0).abs()),
            Roof::Shed => h + rise * (1.0 - t),
        }
    }
}

/// (shape, wall height, peak) of the current room.
static ROOF: RwLock<(Roof, f32, f32)> = RwLock::new((Roof::Flat, 8.0, 8.0));

pub fn set_roof(roof: Roof, h: f32, peak: f32) {
    if let Ok(mut r) = ROOF.write() {
        *r = (roof, h, peak.max(h));
    }
}

/// Ceiling height above depth `z` in the current room.
pub fn ceiling_at(z: f32) -> f32 {
    let (roof, h, peak) = ROOF.read().map(|r| *r).unwrap_or((Roof::Flat, 8.0, 8.0));
    roof.y(h, peak, room().z, z)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mount {
    /// Rests on the floor or on a support surface; slides in x/z, rotates.
    Floor,
    /// Hangs on a side wall (x fixed: left or right); slides in y/z.
    WallX,
    /// Hangs on the back/front wall (z fixed); slides in x/y.
    WallZ,
    /// Hangs from the ceiling; slides in x/z.
    Ceiling,
}

impl Mount {
    pub fn rotates(self) -> bool {
        matches!(self, Mount::Floor | Mount::Ceiling)
    }
}

/// How a Hue fixture spreads its light; drives the renderer's point lights.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LightForm {
    Desk,
    Floor,
    Strip,
    Ceiling,
    Bias,
}

#[derive(Clone, Debug)]
pub struct EntityMeta {
    pub name: String,
    pub label: String,
    /// Catalog kind (`bed.twin`, `lamp.floor`, `tv`, …).
    pub kind: String,
    pub mount: Mount,
    pub parent: Option<usize>,
    /// Home pivot in world feet. Geometry is stored relative to this.
    pub pivot: Vec3,
    /// Home yaw (radians).
    pub yaw: f32,
    /// Bounds at home *before* yaw: `min - pivot` is the local minimum.
    pub min: Vec3,
    pub max: Vec3,
    /// World height of the top other things can be set down on.
    pub surface: Option<f32>,
    /// Hue point light, local to the pivot.
    pub light: Option<Vec3>,
    pub form: Option<LightForm>,
    /// Has an emissive screen whose power can be toggled.
    pub screen: bool,
    /// Hue light id bound in the home document.
    pub hue: Option<String>,
}

impl EntityMeta {
    pub fn local_min(&self) -> Vec3 {
        self.min - self.pivot
    }

    pub fn local_max(&self) -> Vec3 {
        self.max - self.pivot
    }

    /// Height of the support surface above this entity's pivot.
    pub fn surface_local(&self) -> Option<f32> {
        self.surface.map(|s| s - self.pivot.y)
    }

    pub fn light_local(&self) -> Option<Vec3> {
        self.light
    }
}

#[derive(Clone, Debug, Default)]
pub struct SceneMeta {
    pub entities: Vec<EntityMeta>,
}

impl SceneMeta {
    pub fn index(&self, name: &str) -> Option<usize> {
        self.entities.iter().position(|e| e.name == name)
    }
}

/// Placement of an entity in the room: where its pivot is and its yaw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub pos: Vec3,
    pub yaw: f32,
}

impl Placement {
    /// Model matrix taking pivot-relative geometry to the world.
    pub fn model(&self) -> Mat4 {
        Mat4::from_rotation_translation(Quat::from_rotation_y(self.yaw), self.pos)
    }

    pub fn apply(&self, local: Vec3) -> Vec3 {
        self.pos + Quat::from_rotation_y(self.yaw) * local
    }

    pub fn rotate(&self, v: Vec3) -> Vec3 {
        Quat::from_rotation_y(self.yaw) * v
    }
}

pub fn assets_dir() -> Option<PathBuf> {
    // Next to the exe first, so a packaged build never reads a source checkout.
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("assets"));
        }
    }
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("assets"));
    candidates.push(PathBuf::from("assets"));
    candidates.into_iter().find(|p| p.join("sample_home.glb").exists() && p.join("scene.json").exists())
}

/// Where the template room comes from: a `template` folder in the data
/// directory when it holds one, otherwise the shipped sample. This keeps a
/// home that was built on an earlier or a private template looking the same.
pub fn template_dir() -> Option<PathBuf> {
    let own = crate::app::data_dir().join("template");
    if own.join("sample_home.glb").exists() && own.join("scene.json").exists() {
        return Some(own);
    }
    assets_dir()
}

/// Reads the template (sample home) metadata written by the Blender build.
pub fn load(dir: &Path) -> Result<SceneMeta> {
    let path = dir.join("scene.json");
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let root: Value = serde_json::from_str(&text).context("parsing scene.json")?;
    let obj = root
        .get("entities")
        .and_then(Value::as_object)
        .context("scene.json has no entity table; rebuild with assets/blender/build_scene.py")?;

    let v3 = |v: Option<&Value>| -> Option<Vec3> {
        let a = v?.as_array()?;
        Some(Vec3::new(a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32, a.get(2)?.as_f64()? as f32))
    };

    let names: Vec<String> = obj.keys().cloned().collect();
    let mut entities = Vec::with_capacity(names.len());
    for (name, e) in obj {
        let mount = match e.get("mount").and_then(Value::as_str).unwrap_or("floor") {
            "wall_x" => Mount::WallX,
            "wall_z" => Mount::WallZ,
            "ceiling" => Mount::Ceiling,
            _ => Mount::Floor,
        };
        let pivot = v3(e.get("pivot")).with_context(|| format!("{name}: pivot"))?;
        let kind = crate::home::template_kind(name).to_string();
        entities.push(EntityMeta {
            name: name.clone(),
            label: e.get("label").and_then(Value::as_str).unwrap_or(name).to_string(),
            form: crate::home::form_of_kind(&kind),
            screen: crate::home::is_screen_kind(&kind),
            kind,
            mount,
            parent: e.get("parent").and_then(Value::as_str).and_then(|p| names.iter().position(|n| n == p)),
            pivot,
            yaw: 0.0,
            min: v3(e.get("min")).unwrap_or(pivot),
            max: v3(e.get("max")).unwrap_or(pivot),
            surface: e.get("surface").and_then(Value::as_f64).map(|v| v as f32),
            light: v3(e.get("light")).map(|l| l - pivot),
            hue: None,
        });
    }
    Ok(SceneMeta { entities })
}
