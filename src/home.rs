//! The home document: the single source of truth for a user's space.
//!
//! A home is an optional *template* (the shipped sample garden studio, authored in
//! Blender) plus *items* built from the prefab library, inside a room whose
//! size and finishes are parameters.  Agents edit it with a compact op list
//! (see `apply`) and read it back as a few hundred tokens of text (`summary`),
//! so building or restyling a room costs very little of the user's plan.

use std::collections::BTreeSet;
use std::path::PathBuf;

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::prefabs::{self, Params};
use crate::scene_meta::{EntityMeta, LightForm, Mount, Roof, SceneMeta};

pub const TEMPLATE_SAMPLE: &str = "garden_studio";
/// The sample's name before the garden studio; saved homes may still use it.
const TEMPLATE_LEGACY: &str = "tiny_house";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Room {
    pub w: f32,
    pub d: f32,
    pub h: f32,
    #[serde(default = "default_walls")]
    pub walls: String,
    #[serde(default = "default_floor")]
    pub floor: String,
    /// "flat", "arch", "gable" or "shed".
    #[serde(default = "default_roof", skip_serializing_if = "is_flat")]
    pub roof: String,
    /// Height at the highest point of a non-flat ceiling (`h` is the wall height).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub peak: f32,
}

fn default_roof() -> String {
    "flat".into()
}

fn is_flat(s: &str) -> bool {
    s == "flat"
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

impl Room {
    pub fn roof_kind(&self) -> Roof {
        Roof::parse(&self.roof).unwrap_or_default()
    }

    /// Height at the highest point.
    pub fn peak(&self) -> f32 {
        if self.roof_kind() == Roof::Flat {
            self.h
        } else {
            self.peak.max(self.h)
        }
    }

    pub fn ceiling_at(&self, z: f32) -> f32 {
        self.roof_kind().y(self.h, self.peak(), self.d, z)
    }

    fn describe(&self) -> String {
        let mut s = format!("room {}x{}x{} walls={} floor={}", self.w, self.d, self.h, self.walls, self.floor);
        if self.roof_kind() != Roof::Flat {
            s.push_str(&format!(" roof={} peak={}", self.roof_kind().name(), self.peak()));
        }
        s
    }
}

fn default_walls() -> String {
    "plaster".into()
}

fn default_floor() -> String {
    "oak".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Pivot: floor items = footprint centre on the floor; wall items = centre
    /// on the wall plane; ceiling items = attachment point.
    pub pos: [f32; 3],
    /// Degrees; wall items face out of their wall.
    #[serde(default)]
    pub yaw: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inches: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    /// Hue light id bound to this fixture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hue: Option<String>,
    /// Network device (from the scan) this item represents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Picture file shown on art, posters and photo frames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Geometry of a `custom` object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Home {
    pub version: u32,
    pub name: String,
    pub room: Room,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    /// Template entities the user removed.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden: BTreeSet<String>,
    #[serde(default)]
    pub items: Vec<Item>,
    /// Where this room sits in the house plan (feet), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<[f32; 2]>,
    /// Where the sample room's pieces were moved to.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub placed: std::collections::BTreeMap<String, crate::layout::SavedPlacement>,
}

impl Home {
    pub fn sample() -> Self {
        Self {
            version: 1,
            name: "Garden studio".into(),
            room: Room { w: 18.0, d: 12.0, h: 9.0, walls: "plaster".into(), floor: "oak".into(), roof: default_roof(), peak: 0.0 },
            template: Some(TEMPLATE_SAMPLE.into()),
            hidden: BTreeSet::new(),
            items: Vec::new(),
            placed: Default::default(),
            origin: None,
        }
    }

    pub fn empty(name: &str) -> Self {
        Self {
            version: 1,
            name: name.into(),
            room: Room { w: 14.0, d: 12.0, h: 8.0, walls: default_walls(), floor: default_floor(), roof: default_roof(), peak: 0.0 },
            template: None,
            hidden: BTreeSet::new(),
            items: Vec::new(),
            placed: Default::default(),
            origin: None,
        }
    }

    pub fn path() -> PathBuf {
        crate::app::data_dir().join("home.json")
    }

    pub fn load() -> Option<Self> {
        let text = std::fs::read_to_string(Self::path()).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// The authored sample's architecture is used only while the room still
    /// matches it; any resize, refinish or roof change swaps in a generated
    /// shell and keeps every piece of furniture.
    pub fn uses_template_shell(&self) -> bool {
        self.template.is_some() && self.room == Home::sample().room
    }

    /// Entities in the home: visible template pieces plus added items.
    pub fn count(&self, template: &SceneMeta) -> usize {
        let t = if self.template.is_some() { template.entities.iter().filter(|e| !self.hidden.contains(&e.name)).count() } else { 0 };
        t + self.items.len()
    }

    pub fn item(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    fn fresh_id(&self, kind: &str, template: &SceneMeta) -> String {
        let base: String = kind.split('.').next_back().unwrap_or(kind).chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        let taken = |id: &str| self.items.iter().any(|i| i.id == id) || (self.template.is_some() && template.index(id).is_some());
        if !taken(&base) {
            return base;
        }
        (2..).map(|n| format!("{base}{n}")).find(|id| !taken(id)).unwrap()
    }
}

/// Template entity names -> catalog kinds, so agents and the UI treat the
/// authored sample room like any other.
pub fn template_kind(name: &str) -> &'static str {
    match name {
        "desk" => "desk",
        "chair" => "chair.office",
        "bed" => "bed.full",
        "rug" => "rug",
        "plant" => "plant",
        "fridge" => "fridge.mini",
        "shelf" => "dresser",
        "water" => "vase",
        "armchair" => "armchair",
        "coffee" => "table.coffee",
        "art" => "art",
        "monitors" => "monitor",
        "pc" => "pc",
        "hub" => "smart_display",
        "desk_lamp" => "lamp.desk",
        "floor_lamp" => "lamp.floor",
        "tv" => "tv",
        "tv_bias" => "light.bias",
        "bed_strip" => "light.strip",
        "ceiling" => "light.ceiling",
        _ => "box",
    }
}

pub fn form_of_kind(kind: &str) -> Option<LightForm> {
    Some(match kind {
        "lamp.desk" | "lamp.table" => LightForm::Desk,
        "lamp.floor" => LightForm::Floor,
        "light.strip" => LightForm::Strip,
        "light.ceiling" => LightForm::Ceiling,
        "light.bias" => LightForm::Bias,
        _ => return None,
    })
}

pub fn is_screen_kind(kind: &str) -> bool {
    matches!(kind, "tv" | "tv.stand" | "monitor" | "laptop" | "smart_display")
}

/// Everything the renderer and layout need for one home.
pub struct Compiled {
    pub meta: SceneMeta,
    /// Prefab geometry per meta entity index (empty for template entities).
    pub parts: Vec<Vec<prefabs::Part>>,
    /// Procedural room shell when there is no template.
    pub shell: Option<Vec<prefabs::Part>>,
}

fn wall_of(item: &Item, room: &Room) -> Option<(Mount, f32, f32)> {
    // (mount, yaw degrees, fixed coordinate)
    Some(match item.wall.as_deref()? {
        "left" => (Mount::WallX, 90.0, 0.0),
        "right" => (Mount::WallX, -90.0, room.w),
        "back" => (Mount::WallZ, 0.0, 0.0),
        "front" => (Mount::WallZ, 180.0, room.d),
        _ => return None,
    })
}

pub fn compile(home: &Home, template: Option<&SceneMeta>) -> Compiled {
    let mut entities: Vec<EntityMeta> = Vec::new();
    let mut parts = Vec::new();
    if let (Some(_), Some(t)) = (&home.template, template) {
        for e in &t.entities {
            if !home.hidden.contains(&e.name) {
                entities.push(e.clone());
                parts.push(Vec::new());
            }
        }
        // Parents must index the filtered list.
        let names: Vec<String> = entities.iter().map(|e| e.name.clone()).collect();
        for (i, e) in entities.iter_mut().enumerate() {
            let pname = t.entities.iter().find(|x| x.name == names[i]).and_then(|x| x.parent).map(|p| t.entities[p].name.clone());
            e.parent = pname.and_then(|p| names.iter().position(|n| *n == p));
        }
    }
    let mut openings = Vec::new();
    for item in &home.items {
        let pf = prefabs::build(
            &item.kind,
            &Params {
                size: item.size,
                color: item.color.as_deref(),
                material: item.material.as_deref(),
                inches: item.inches,
                image: item.image.as_deref(),
                parts: item.parts.as_ref(),
            },
        );
        let (lo, hi) = prefabs::bounds(&pf.parts);
        let (mount, yaw) = match (pf.mount, wall_of(item, &home.room)) {
            (Mount::WallX | Mount::WallZ, Some((m, yaw, _))) => (m, yaw),
            (Mount::WallX | Mount::WallZ, None) => (Mount::WallZ, item.yaw),
            (m, _) => (m, item.yaw),
        };
        let pivot = Vec3::from_array(item.pos);
        if item.kind == "window" {
            // Inside the frame, so the wall still meets the trim.
            let inset = 0.08;
            let side = match item.wall.as_deref() {
                Some("left") => Some((prefabs::Wall::Left, pivot.z)),
                Some("right") => Some((prefabs::Wall::Right, pivot.z)),
                Some("back") => Some((prefabs::Wall::Back, pivot.x)),
                Some("front") => Some((prefabs::Wall::Front, pivot.x)),
                _ => None,
            };
            if let Some((wall, at)) = side {
                openings.push(prefabs::Opening {
                    wall,
                    u: [at + lo.x + inset, at + hi.x - inset],
                    v: [pivot.y + lo.y + inset, pivot.y + hi.y - inset],
                });
            }
        }
        entities.push(EntityMeta {
            name: item.id.clone(),
            label: item.label.clone().unwrap_or(pf.label.clone()),
            kind: item.kind.clone(),
            mount,
            parent: None,
            pivot,
            yaw: yaw.to_radians(),
            min: pivot + lo,
            max: pivot + hi,
            surface: pf.surface.map(|s| pivot.y + s),
            light: pf.light.map(|(_, l)| l),
            form: pf.light.map(|(f, _)| f),
            screen: pf.screen,
            hue: item.hue.clone(),
        });
        parts.push(pf.parts);
    }
    let shell = (!home.uses_template_shell()).then(|| prefabs::room_shell(&home.room, &openings));
    Compiled { meta: SceneMeta { entities }, parts, shell }
}

// ---- agent ops -------------------------------------------------------------------

/// Result of one op, reported back to the agent in a single short line.
pub struct OpOutcome {
    pub ok: bool,
    pub text: String,
}

/// What an op batch changed, so the app knows how much to rebuild.
#[derive(Default)]
pub struct Effects {
    pub geometry: bool,
    pub lights: Vec<(String, Value)>,
    pub scene: Option<String>,
    pub focus: Option<String>,
    pub moves: Vec<(String, [f32; 3], Option<f32>)>,
}

fn f(v: &Value, k: &str) -> Option<f32> {
    v.get(k).and_then(Value::as_f64).map(|x| x as f32)
}

fn arr<const N: usize>(v: &Value, k: &str) -> Option<[f32; N]> {
    let a = v.get(k)?.as_array()?;
    if a.len() != N {
        return None;
    }
    let mut out = [0.0; N];
    for (o, x) in out.iter_mut().zip(a) {
        *o = x.as_f64()? as f32;
    }
    Some(out)
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// Applies a batch of ops to the document.  Placement ops on template
/// entities and light ops are returned in `Effects` for the app to execute.
pub fn apply(home: &mut Home, ops: &[Value], template: &SceneMeta) -> (Vec<OpOutcome>, Effects) {
    let mut out = Vec::new();
    let mut fx = Effects::default();
    let empty = SceneMeta::default();
    for op in ops {
        // Template entities only exist while the home uses the template.
        let template = if home.template.is_some() { template } else { &empty };
        let Some((name, v)) = op.as_object().and_then(|o| o.iter().next()) else {
            out.push(OpOutcome { ok: false, text: "op must be {\"name\": {...}}".into() });
            continue;
        };
        let res: Result<String, String> = (|| match name.as_str() {
            "template" => {
                let t = v.as_str().unwrap_or("");
                match t {
                    TEMPLATE_SAMPLE | TEMPLATE_LEGACY => {
                        *home = Home { name: home.name.clone(), ..Home::sample() };
                    }
                    "empty" | "none" => {
                        let gone = home.count(template) - home.items.len();
                        home.template = None;
                        home.hidden.clear();
                        fx.geometry = true;
                        return Ok(format!("template none: removed {gone} sample pieces (undo restores them)"));
                    }
                    _ => return Err(format!("unknown template {t}")),
                }
                fx.geometry = true;
                Ok(format!("template {t}"))
            }
            "room" => {
                // Template furniture always survives: a resized sample keeps
                // every piece and gets a generated shell (see uses_template_shell).
                if let Some([w, d, h]) = arr::<3>(v, "size") {
                    home.room.w = w.clamp(6.0, 60.0);
                    home.room.d = d.clamp(6.0, 60.0);
                    home.room.h = h.clamp(6.0, 16.0);
                }
                if let Some(r) = s(v, "roof") {
                    let kind = Roof::parse(r).ok_or(format!("unknown roof {r} (flat, arch, gable, shed)"))?;
                    home.room.roof = kind.name().into();
                }
                if let Some(p) = f(v, "peak") {
                    home.room.peak = p.clamp(home.room.h, home.room.h + 14.0);
                    if home.room.roof_kind() == Roof::Flat && p > home.room.h + 0.05 {
                        home.room.roof = "gable".into();
                    }
                }
                if home.room.roof_kind() != Roof::Flat && home.room.peak <= home.room.h {
                    home.room.peak = home.room.h + (home.room.d * 0.2).min(3.0);
                }
                // Hanging fixtures follow the new ceiling.
                let room = home.room.clone();
                for it in home.items.iter_mut().filter(|i| i.kind == "light.ceiling") {
                    it.pos[1] = room.ceiling_at(it.pos[2]);
                }
                if let Some(x) = s(v, "walls") {
                    home.room.walls = x.into();
                }
                if let Some(x) = s(v, "floor") {
                    home.room.floor = x.into();
                }
                if let Some(x) = s(v, "name") {
                    home.name = x.into();
                }
                // Where the room sits in the house plan (for the whole-house view).
                if let Some([x, z]) = arr::<2>(v, "at") {
                    home.origin = Some([x.clamp(-500.0, 500.0), z.clamp(-500.0, 500.0)]);
                }
                fx.geometry = true;
                Ok(home.room.describe())
            }
            "add" => {
                let kind = s(v, "kind").ok_or("add needs kind")?.to_string();
                if prefabs::info(&kind).is_none() {
                    return Err(format!("unknown kind {kind} (see catalog)"));
                }
                let id = match s(v, "id") {
                    Some(id) if home.item(id).is_none() && template.index(id).is_none() => id.to_string(),
                    Some(id) => return Err(format!("id {id} exists")),
                    None => home.fresh_id(&kind, template),
                };
                let info = prefabs::info(&kind).unwrap();
                let image = s(v, "image").map(str::to_string);
                if let Some(img) = &image {
                    if !std::path::Path::new(img).exists() {
                        return Err(format!("no picture at {img} (use the number of an attached image)"));
                    }
                }
                let parts = v.get("parts").cloned();
                if kind == "custom" && !parts.as_ref().is_some_and(|p| p.as_array().is_some_and(|a| !a.is_empty())) {
                    return Err("custom needs parts: [{\"box\":{...}}, ...]".into());
                }
                // Pictures keep their shape: size from the image when not given.
                let size = arr::<3>(v, "size").or_else(|| image.as_deref().and_then(|img| picture_size(&kind, img)));
                let at = arr::<2>(v, "at").ok_or("add needs at:[x,z] (wall items: [along,y])")?;
                let wall = s(v, "wall").map(str::to_string);
                let pf_mount = prefabs::build(&kind, &Params { size, inches: f(v, "inches"), ..Default::default() }).mount;
                let room = &home.room;
                let pos = match (pf_mount, wall.as_deref()) {
                    (Mount::WallX | Mount::WallZ, w) => {
                        let w = w.unwrap_or("back");
                        let y = at[1];
                        match w {
                            "left" => [0.02, y, at[0]],
                            "right" => [room.w - 0.02, y, at[0]],
                            "front" => [at[0], y, room.d - 0.02],
                            _ => [at[0], y, 0.02],
                        }
                    }
                    (Mount::Ceiling, _) => [at[0], room.ceiling_at(at[1]), at[1]],
                    _ => [at[0], f(v, "y").unwrap_or(0.0), at[1]],
                };
                let is_wall = matches!(pf_mount, Mount::WallX | Mount::WallZ);
                // A loft's open side (rail and ladder, local +x) faces the room.
                let yaw = match f(v, "yaw") {
                    Some(y) => y,
                    None if kind == "loft" && at[0] > room.w / 2.0 => 180.0,
                    None => 0.0,
                };
                home.items.push(Item {
                    id: id.clone(),
                    kind: kind.clone(),
                    label: s(v, "label").map(str::to_string),
                    pos,
                    yaw,
                    wall: if is_wall { Some(wall.unwrap_or_else(|| "back".into())) } else { None },
                    size,
                    inches: f(v, "inches"),
                    color: s(v, "color").map(str::to_string),
                    material: s(v, "material").map(str::to_string),
                    hue: s(v, "hue").map(str::to_string),
                    device: s(v, "device").map(str::to_string),
                    image,
                    parts,
                });
                fx.geometry = true;
                let sz = size.unwrap_or(info.size);
                Ok(format!("added {id} ({kind} {}x{}x{})", sz[0], sz[1], sz[2]))
            }
            "move" => {
                let id = s(v, "id").ok_or("move needs id")?;
                // Wall items can change walls: {"move":{"id","wall":"left","at":[along,y]}}.
                if let Some(w) = s(v, "wall") {
                    if !matches!(w, "left" | "right" | "back" | "front") {
                        return Err(format!("unknown wall {w} (left, right, back, front)"));
                    }
                    let room = home.room.clone();
                    let item =
                        home.items.iter_mut().find(|i| i.id == id && i.wall.is_some()).ok_or(format!("{id} isn't hanging on a wall"))?;
                    let along_max = if matches!(w, "left" | "right") { room.d } else { room.w };
                    let at = arr::<2>(v, "at").unwrap_or([along_max / 2.0, item.pos[1]]);
                    let (along, y) = (at[0].clamp(0.0, along_max), at[1].clamp(0.0, room.h));
                    item.pos = match w {
                        "left" => [0.02, y, along],
                        "right" => [room.w - 0.02, y, along],
                        "front" => [along, y, room.d - 0.02],
                        _ => [along, y, 0.02],
                    };
                    item.wall = Some(w.to_string());
                    fx.geometry = true;
                    return Ok(format!("moved {id} to the {w} wall"));
                }
                let at = arr::<2>(v, "at").ok_or("move needs at")?;
                if let Some(item) = home.items.iter_mut().find(|i| i.id == id) {
                    if item.wall.is_some() {
                        match item.wall.as_deref() {
                            Some("left") | Some("right") => {
                                item.pos[2] = at[0];
                                item.pos[1] = at[1];
                            }
                            _ => {
                                item.pos[0] = at[0];
                                item.pos[1] = at[1];
                            }
                        }
                    } else {
                        item.pos[0] = at[0];
                        item.pos[2] = at[1];
                        if let Some(y) = f(v, "y") {
                            item.pos[1] = y;
                        }
                    }
                    fx.moves.push((id.to_string(), item.pos, Some(item.yaw)));
                    Ok(format!("moved {id}"))
                } else if template.index(id).is_some() {
                    fx.moves.push((id.to_string(), [at[0], f(v, "y").unwrap_or(f32::NAN), at[1]], None));
                    Ok(format!("moved {id}"))
                } else {
                    Err(format!("no {id}"))
                }
            }
            "rotate" => {
                let id = s(v, "id").ok_or("rotate needs id")?;
                let yaw = f(v, "yaw").ok_or("rotate needs yaw (degrees)")?;
                if let Some(item) = home.items.iter_mut().find(|i| i.id == id) {
                    item.yaw = yaw;
                    fx.moves.push((id.to_string(), item.pos, Some(yaw)));
                } else if template.index(id).is_some() {
                    fx.moves.push((id.to_string(), [f32::NAN; 3], Some(yaw)));
                } else {
                    return Err(format!("no {id}"));
                }
                Ok(format!("rotated {id} {yaw}°"))
            }
            "set" => {
                let id = s(v, "id").ok_or("set needs id")?;
                let item = home
                    .items
                    .iter_mut()
                    .find(|i| i.id == id)
                    .ok_or(format!("{id} is part of the sample room; only added items can be restyled"))?;
                if let Some(sz) = arr::<3>(v, "size") {
                    item.size = Some(sz);
                }
                // Whichever surface is set last wins.
                if let Some(x) = s(v, "color") {
                    item.color = Some(x.into());
                    item.material = None;
                }
                if let Some(x) = s(v, "material") {
                    item.material = Some(x.into());
                    if s(v, "color").is_none() {
                        item.color = None;
                    }
                }
                if let Some(x) = s(v, "label") {
                    item.label = Some(x.into());
                }
                if let Some(x) = f(v, "inches") {
                    item.inches = Some(x);
                }
                if let Some(x) = s(v, "hue") {
                    item.hue = Some(x.into());
                }
                if let Some(x) = s(v, "image") {
                    if !std::path::Path::new(x).exists() {
                        return Err(format!("no picture at {x}"));
                    }
                    item.image = Some(x.into());
                    if arr::<3>(v, "size").is_none() {
                        if let Some(sz) = picture_size(&item.kind, x) {
                            item.size = Some(sz);
                        }
                    }
                }
                if let Some(p) = v.get("parts") {
                    item.parts = Some(p.clone());
                }
                fx.geometry = true;
                Ok(format!("updated {id}"))
            }
            "remove" => {
                let id = v.as_str().or_else(|| s(v, "id")).ok_or("remove needs id")?;
                let before = home.items.len();
                home.items.retain(|i| i.id != id);
                if home.items.len() == before {
                    if template.index(id).is_some() {
                        home.hidden.insert(id.to_string());
                    } else {
                        return Err(format!("no {id}"));
                    }
                }
                fx.geometry = true;
                Ok(format!("removed {id}"))
            }
            "light" => {
                let id = s(v, "id").ok_or("light needs id")?.to_string();
                fx.lights.push((id.clone(), v.clone()));
                Ok(format!("light {id}"))
            }
            "scene" => {
                let sc = v.as_str().ok_or("scene needs a name")?.to_string();
                fx.scene = Some(sc.clone());
                Ok(format!("scene {sc}"))
            }
            "focus" => {
                fx.focus = v.as_str().map(str::to_string);
                Ok("focused".into())
            }
            other => Err(format!("unknown op {other}")),
        })();
        out.push(match res {
            Ok(text) => OpOutcome { ok: true, text },
            Err(text) => OpOutcome { ok: false, text },
        });
    }
    (out, fx)
}

/// A picture's frame sized to the image (longest side about 3 ft for art and
/// posters, 0.8 ft for desk frames).
pub fn picture_size(kind: &str, path: &str) -> Option<[f32; 3]> {
    if !prefabs::shows_picture(kind) {
        return None;
    }
    let (w, h) = image::image_dimensions(path).ok()?;
    let aspect = w.max(1) as f32 / h.max(1) as f32;
    let long = match kind {
        "photo.frame" => 0.8,
        "poster" => 3.0,
        _ => 3.2,
    };
    let (fw, fh) = if aspect >= 1.0 { (long, long / aspect) } else { (long * aspect, long) };
    let depth = match kind {
        "poster" => 0.03,
        "photo.frame" => 0.3,
        _ => 0.08,
    };
    Some([fw, fh, depth])
}

/// World-space footprint rectangle of an entity for the ASCII plan.
fn footprint(e: &EntityMeta, yaw: f32, pivot: Vec3) -> (f32, f32, f32, f32) {
    let lo = e.local_min();
    let hi = e.local_max();
    let q = Quat::from_rotation_y(yaw);
    let mut x0 = f32::INFINITY;
    let mut x1 = f32::NEG_INFINITY;
    let mut z0 = f32::INFINITY;
    let mut z1 = f32::NEG_INFINITY;
    for k in 0..4 {
        let c = Vec3::new(if k & 1 == 0 { lo.x } else { hi.x }, 0.0, if k & 2 == 0 { lo.z } else { hi.z });
        let w = pivot + q * c;
        x0 = x0.min(w.x);
        x1 = x1.max(w.x);
        z0 = z0.min(w.z);
        z1 = z1.max(w.z);
    }
    (x0, z0, x1, z1)
}

/// Compact text the agent reads: room, every entity on one line, and
/// optionally an ASCII plan (1 char = 0.5 ft).
pub fn summary(home: &Home, meta: &SceneMeta, placements: &[crate::scene_meta::Placement], plan: bool) -> String {
    let r = &home.room;
    let mut s = format!(
        "home \"{}\" room {}x{}x{} ft (x 0..{} right, z 0..{} toward viewer; back wall z=0, left wall x=0) walls={} floor={}{}{}\n",
        home.name,
        r.w,
        r.d,
        r.h,
        r.w,
        r.d,
        r.walls,
        r.floor,
        if r.roof_kind() != Roof::Flat {
            format!(" roof={} peak={} (ridge along x)", r.roof_kind().name(), r.peak())
        } else {
            String::new()
        },
        if home.template.is_some() { " template=garden_studio" } else { "" }
    );
    s.push_str("id kind @x,z y yaw size(w,h,d)\n");
    for (i, e) in meta.entities.iter().enumerate() {
        let p = placements.get(i).copied().unwrap_or(crate::scene_meta::Placement { pos: e.pivot, yaw: e.yaw });
        let size = e.max - e.min;
        let wall = match e.mount {
            Mount::WallX => {
                if p.pos.x < r.w / 2.0 {
                    " wall=left"
                } else {
                    " wall=right"
                }
            }
            Mount::WallZ => {
                if p.pos.z < r.d / 2.0 {
                    " wall=back"
                } else {
                    " wall=front"
                }
            }
            Mount::Ceiling => " ceiling",
            Mount::Floor => "",
        };
        s.push_str(&format!(
            "{} {} @{:.1},{:.1} {} {:.0}° {:.1}x{:.1}x{:.1}{}\n",
            e.name,
            e.kind,
            p.pos.x,
            p.pos.z,
            if p.pos.y.abs() > 0.05 { format!("y{:.1}", p.pos.y) } else { "-".into() },
            p.yaw.to_degrees(),
            size.x,
            size.y,
            size.z,
            wall
        ));
    }
    if plan {
        let cols = (r.w / 0.5).round() as usize;
        let rows = (r.d / 0.5).round() as usize;
        let mut grid = vec![vec!['.'; cols]; rows];
        let mut legend = Vec::new();
        let letters: Vec<char> = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789".chars().collect();
        let mut order: Vec<usize> = (0..meta.entities.len()).filter(|&i| meta.entities[i].mount == Mount::Floor).collect();
        order.sort_by(|a, b| {
            let sa = meta.entities[*a].max - meta.entities[*a].min;
            let sb = meta.entities[*b].max - meta.entities[*b].min;
            (sb.x * sb.z).partial_cmp(&(sa.x * sa.z)).unwrap_or(std::cmp::Ordering::Equal)
        });
        for (n, &i) in order.iter().enumerate() {
            let e = &meta.entities[i];
            let p = placements.get(i).copied().unwrap_or(crate::scene_meta::Placement { pos: e.pivot, yaw: e.yaw });
            let ch = letters[n % letters.len()];
            let (x0, z0, x1, z1) = footprint(e, p.yaw, p.pos);
            for row in grid.iter_mut().take(((z1 / 0.5).ceil() as usize).min(rows)).skip((z0 / 0.5).max(0.0) as usize) {
                for c in row.iter_mut().take(((x1 / 0.5).ceil() as usize).min(cols)).skip((x0 / 0.5).max(0.0) as usize) {
                    *c = ch;
                }
            }
            legend.push(format!("{ch}={}", e.name));
        }
        s.push_str("plan (top = back wall z=0, left = x=0, 1 char = 0.5 ft):\n");
        for row in grid {
            s.push_str(&row.into_iter().collect::<String>());
            s.push('\n');
        }
        s.push_str(&legend.join(" "));
        s.push('\n');
    }
    s
}
