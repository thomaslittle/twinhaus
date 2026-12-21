//! The normalized floor plan every importer produces.
//!
//! Conventions, shared by every type in this module:
//! * all lengths are in **feet**;
//! * plan view: `x` grows to the right, `y` grows "down" the page (depth),
//!   so a plan drawn with north up has north at small `y`;
//! * the origin sits at the minimum corner of everything that was imported
//!   (all levels share one origin, so storeys stack correctly).

use serde::{Deserialize, Serialize};

/// A whole imported plan: one or more levels plus notes about how it was read.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct FloorPlan {
    /// Which importer produced it: "dxf", "svg", "ifc", "roomplan", "geojson",
    /// "sweethome3d", "json".
    pub source: String,
    /// How the length unit was decided, e.g. `DXF $INSUNITS=inches`.
    pub units_note: String,
    /// Floors / storeys, lowest first. Most files have exactly one.
    pub levels: Vec<Level>,
    /// Human-readable, specific notes about anything guessed or skipped.
    pub warnings: Vec<String>,
}

/// One floor of the building.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Level {
    pub name: String,
    /// Floor elevation above the lowest level, in feet.
    pub elevation_ft: f32,
    pub rooms: Vec<Room>,
    pub walls: Vec<Wall>,
    pub openings: Vec<Opening>,
    /// Furniture hints (RoomPlan objects, DXF furniture blocks, Sweet Home 3D pieces).
    #[serde(default)]
    pub furniture: Vec<Furniture>,
}

/// A room footprint.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Room {
    pub name: String,
    /// Closed polygon (first point is not repeated), counter-clockwise on screen
    /// is not guaranteed; use [`Room::area_sqft`] for the unsigned area.
    pub polygon_ft: Vec<[f32; 2]>,
    /// Ceiling / wall height when the source knows it.
    pub height_ft: Option<f32>,
    /// Coarse type guessed from the name: bedroom, bathroom, kitchen, living,
    /// dining, office, closet, laundry, garage, hallway, entry, storage,
    /// outdoor, basement, stairs, utility, pantry.
    pub kind: Option<String>,
    /// A dimension label found inside the room, e.g. `12'-6" x 10'`. Hint only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimension_hint: Option<String>,
}

/// A wall as a centreline segment.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Wall {
    pub a: [f32; 2],
    pub b: [f32; 2],
    /// Wall thickness. `0.0` means the source drew the wall as a single line
    /// and the thickness is unknown (use the app default).
    pub thickness_ft: f32,
    pub height_ft: Option<f32>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum OpeningKind {
    Door,
    Window,
}

/// A door or window.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Opening {
    pub kind: OpeningKind,
    /// Centre of the opening in plan, on (or very near) its wall.
    pub at: [f32; 2],
    pub width_ft: f32,
    pub height_ft: Option<f32>,
    /// Height of the bottom of the opening above the floor (0 for doors).
    pub sill_ft: Option<f32>,
    /// Index into [`Level::walls`] of the wall it sits in, when one is within ~1.5 ft.
    pub wall: Option<usize>,
}

/// A piece of furniture or a fixture.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Furniture {
    /// bed, sofa, table, chair, storage, television, refrigerator, stove, oven,
    /// sink, toilet, bathtub, dishwasher, washerDryer, fireplace, stairs, ...
    pub category: String,
    pub center_ft: [f32; 2],
    /// `[width (along its local x), height, depth]`.
    pub size_ft: [f32; 3],
    /// Rotation of the piece's local x axis in plan, degrees, from +x toward +y.
    pub yaw_deg: f32,
}

impl Room {
    /// Unsigned polygon area in square feet.
    pub fn area_sqft(&self) -> f32 {
        let p = &self.polygon_ft;
        let n = p.len();
        if n < 3 {
            return 0.0;
        }
        let mut s = 0.0f64;
        for i in 0..n {
            let a = p[i];
            let b = p[(i + 1) % n];
            s += a[0] as f64 * b[1] as f64 - b[0] as f64 * a[1] as f64;
        }
        (s * 0.5).abs() as f32
    }

    /// `[min_x, min_y, max_x, max_y]` of the polygon.
    pub fn bounds(&self) -> [f32; 4] {
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for p in &self.polygon_ft {
            b[0] = b[0].min(p[0]);
            b[1] = b[1].min(p[1]);
            b[2] = b[2].max(p[0]);
            b[3] = b[3].max(p[1]);
        }
        b
    }
}

impl Wall {
    pub fn length_ft(&self) -> f32 {
        ((self.b[0] - self.a[0]).powi(2) + (self.b[1] - self.a[1]).powi(2)).sqrt()
    }
}

impl FloorPlan {
    pub fn room_count(&self) -> usize {
        self.levels.iter().map(|l| l.rooms.len()).sum()
    }

    /// All rooms across all levels.
    pub fn rooms(&self) -> impl Iterator<Item = &Room> {
        self.levels.iter().flat_map(|l| l.rooms.iter())
    }

    /// Finds a room by case-insensitive name.
    pub fn room(&self, name: &str) -> Option<&Room> {
        self.rooms().find(|r| r.name.eq_ignore_ascii_case(name))
    }

    /// A compact multi-line text summary (cheap to show users or hand to an AI).
    pub fn summary(&self) -> String {
        let mut s = format!("source={} units: {}\n", self.source, self.units_note);
        for l in &self.levels {
            s.push_str(&format!(
                "level \"{}\" elev={:.1}ft rooms={} walls={} doors={} windows={} furniture={}\n",
                l.name,
                l.elevation_ft,
                l.rooms.len(),
                l.walls.len(),
                l.openings.iter().filter(|o| o.kind == OpeningKind::Door).count(),
                l.openings.iter().filter(|o| o.kind == OpeningKind::Window).count(),
                l.furniture.len()
            ));
            for r in &l.rooms {
                let b = r.bounds();
                s.push_str(&format!(
                    "  room \"{}\"{} {:.1}x{:.1}ft area={:.0}sqft{}\n",
                    r.name,
                    r.kind.as_ref().map(|k| format!(" ({k})")).unwrap_or_default(),
                    b[2] - b[0],
                    b[3] - b[1],
                    r.area_sqft(),
                    r.height_ft.map(|h| format!(" h={h:.1}")).unwrap_or_default()
                ));
            }
        }
        for w in &self.warnings {
            s.push_str(&format!("warning: {w}\n"));
        }
        s
    }
}
