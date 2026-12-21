//! Apple RoomPlan `CapturedRoom` / `CapturedStructure` JSON (the Codable
//! export apps write from an iPhone or iPad LiDAR scan).
//!
//! Each surface has `dimensions` `[x, y, z]` in metres and a 4x4 `transform`
//! (column-major, flat 16 floats or 4 columns). World is y-up; the plan uses
//! x and z. `category` is either a string or a one-key object such as
//! `{"door": {"isOpen": false}}`. iOS 17 `floors[].polygonCorners` and
//! `sections[].label` are used when present.

use serde_json::Value;

use super::arrange::{self, FaceOpts, Seg};
use super::build::{self, BuildOpts, RawFurniture, RawLevel, RawOpening, RawPlan, RawRoom, RawWall};
use super::geom::*;
use super::model::{FloorPlan, OpeningKind};
use super::names;
use super::ImportError;

const M2FT: f64 = 3.280_84;

/// Column-major 4x4 as 16 floats.
fn transform(v: &Value) -> Option<[f64; 16]> {
    let arr = v.as_array()?;
    let mut out = [0.0; 16];
    if arr.len() == 16 {
        for (i, x) in arr.iter().enumerate() {
            out[i] = x.as_f64()?;
        }
        return Some(out);
    }
    if arr.len() == 4 {
        for (c, col) in arr.iter().enumerate() {
            let col = col.as_array()?;
            for r in 0..4 {
                out[c * 4 + r] = col.get(r)?.as_f64()?;
            }
        }
        return Some(out);
    }
    None
}

fn dims(v: &Value) -> Option<[f64; 3]> {
    let a = v.as_array()?;
    Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2).and_then(|x| x.as_f64()).unwrap_or(0.0)])
}

fn category(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.keys().next().cloned(),
        _ => None,
    }
}

struct Surf {
    id: Option<String>,
    parent: Option<String>,
    cat: Option<String>,
    m: [f64; 16],
    d: [f64; 3],
    story: i64,
    corners: Vec<[f64; 3]>,
    curved: bool,
}

fn surf(v: &Value) -> Option<Surf> {
    let m = transform(v.get("transform")?)?;
    let d = dims(v.get("dimensions")?)?;
    let corners = v
        .get("polygonCorners")
        .and_then(|c| c.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    p.as_array().map(|q| {
                        [
                            q.first().and_then(|x| x.as_f64()).unwrap_or(0.0),
                            q.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0),
                            q.get(2).and_then(|x| x.as_f64()).unwrap_or(0.0),
                        ]
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Surf {
        id: v.get("identifier").and_then(|x| x.as_str()).map(String::from),
        parent: v.get("parentIdentifier").and_then(|x| x.as_str()).map(String::from),
        cat: category(v.get("category")),
        m,
        d,
        story: v.get("story").and_then(|x| x.as_i64()).unwrap_or(0),
        corners,
        curved: v.get("curve").is_some_and(|c| !c.is_null()),
    })
}

impl Surf {
    fn center(&self) -> [f64; 3] {
        [self.m[12], self.m[13], self.m[14]]
    }
    fn plan_center(&self) -> P {
        [self.m[12] * M2FT, self.m[14] * M2FT]
    }
    /// Local x axis projected to plan.
    fn plan_x(&self) -> P {
        norm([self.m[0], self.m[2]])
    }
    fn world(&self, p: [f64; 3]) -> [f64; 3] {
        let m = &self.m;
        [
            m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
            m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
            m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
        ]
    }
    fn bottom(&self) -> f64 {
        self.center()[1] - self.d[1] * 0.5
    }
    fn wall_seg(&self) -> Seg {
        let c = self.plan_center();
        let u = self.plan_x();
        let h = self.d[0] * M2FT * 0.5;
        (sub(c, mul(u, h)), add(c, mul(u, h)))
    }
}

fn arr<'a>(v: &'a Value, key: &str) -> Vec<&'a Value> {
    v.get(key).and_then(|a| a.as_array()).map(|a| a.iter().collect()).unwrap_or_default()
}

struct Capture<'a> {
    v: &'a Value,
}

fn room_polygon(walls: &[Surf], floors: &[Surf]) -> (Option<Vec<P>>, &'static str) {
    // iOS 17 floor polygon.
    for f in floors {
        if f.corners.len() >= 3 {
            let poly: Vec<P> = f
                .corners
                .iter()
                .map(|c| {
                    let w = f.world(*c);
                    [w[0] * M2FT, w[2] * M2FT]
                })
                .collect();
            if area(&poly) > 4.0 {
                return (Some(poly), "floor polygon");
            }
        }
    }
    let segs: Vec<Seg> = walls.iter().map(|w| w.wall_seg()).collect();
    if segs.len() >= 3 {
        let mut all = segs.clone();
        let fix = arrange::close_gaps(&segs, 0.5, 2.0, 1.5);
        all.extend(fix.added);
        let faces = arrange::find_faces(&all, &FaceOpts { tol: 0.5, min_area: 10.0, min_width: 1.0 });
        if let Some(f) = faces.into_iter().max_by(|a, b| a.net_area.total_cmp(&b.net_area)) {
            return (Some(f.poly), "walls");
        }
        let pts: Vec<P> = segs.iter().flat_map(|s| [s.0, s.1]).collect();
        let hull = convex_hull(&pts);
        if hull.len() >= 3 {
            return (Some(hull), "outline of the walls");
        }
    }
    (None, "")
}

pub fn import(bytes: &[u8]) -> Result<FloorPlan, ImportError> {
    let root: Value = serde_json::from_slice(bytes)
        .map_err(|e| ImportError::Malformed { format: "RoomPlan JSON", detail: format!("the JSON is invalid ({e})") })?;
    let mut warnings: Vec<String> = Vec::new();
    // CapturedStructure has rooms[]; a CapturedRoom is itself one room.
    let captures: Vec<Capture> = match root.get("rooms").and_then(|r| r.as_array()) {
        Some(rs) if rs.iter().any(|r| r.get("walls").is_some()) => {
            rs.iter().filter(|r| r.get("walls").is_some()).map(|v| Capture { v }).collect()
        }
        _ => vec![Capture { v: &root }],
    };
    let mut levels: Vec<(i64, RawLevel)> = Vec::new();
    let mut seen_ids: std::collections::HashSet<String> = Default::default();
    let mut room_no = 0;
    let mut floor_ys: Vec<f64> = Vec::new();
    for cap in &captures {
        let v = cap.v;
        let walls: Vec<Surf> = arr(v, "walls").into_iter().filter_map(surf).collect();
        if walls.iter().any(|w| w.curved) {
            warnings.push("Curved walls in the scan were approximated as straight walls.".into());
        }
        let floors: Vec<Surf> = arr(v, "floors").into_iter().filter_map(surf).collect();
        let floor_y = floors
            .iter()
            .map(|f| f.center()[1])
            .fold(None, |a: Option<f64>, y| Some(a.map_or(y, |a| a.min(y))))
            .or_else(|| walls.iter().map(|w| w.bottom()).fold(None, |a: Option<f64>, y| Some(a.map_or(y, |a| a.min(y)))))
            .unwrap_or(0.0);
        floor_ys.push(floor_y);
        let story = v.get("story").and_then(|x| x.as_i64()).or_else(|| walls.first().map(|w| w.story)).unwrap_or(0);
        let li = match levels.iter().position(|l| l.0 == story) {
            Some(i) => i,
            None => {
                levels.push((
                    story,
                    RawLevel {
                        name: if story == 0 { "Ground floor".into() } else { format!("Story {story}") },
                        elevation: floor_y * M2FT,
                        ..Default::default()
                    },
                ));
                levels.len() - 1
            }
        };
        let level = &mut levels[li].1;
        let wall_h = walls.iter().map(|w| w.d[1]).fold(0.0, f64::max) * M2FT;
        let mut wall_index: Vec<(String, usize)> = Vec::new();
        for w in &walls {
            if let Some(id) = &w.id {
                if !seen_ids.insert(id.clone()) {
                    continue;
                }
                wall_index.push((id.clone(), level.walls.len()));
            }
            let (a, b) = w.wall_seg();
            level.walls.push(RawWall { a, b, thickness: (w.d[2] * M2FT).max(0.0), height: Some(w.d[1] * M2FT) });
        }
        for (key, kind) in [("doors", OpeningKind::Door), ("windows", OpeningKind::Window), ("openings", OpeningKind::Door)] {
            for o in arr(v, key).into_iter().filter_map(surf) {
                if let Some(id) = &o.id {
                    if !seen_ids.insert(id.clone()) {
                        continue;
                    }
                }
                let sill = (o.bottom() - floor_y).max(0.0) * M2FT;
                let mut dir = Some(o.plan_x());
                if let Some(p) = &o.parent {
                    if let Some(&(_, wi)) = wall_index.iter().find(|(id, _)| id == p) {
                        let w = &level.walls[wi];
                        dir = Some(norm(sub(w.b, w.a)));
                    }
                }
                let k = match o.cat.as_deref() {
                    Some("window") => OpeningKind::Window,
                    Some("door") | Some("opening") => OpeningKind::Door,
                    _ => kind,
                };
                level.openings.push(RawOpening {
                    kind: k,
                    at: o.plan_center(),
                    width: o.d[0] * M2FT,
                    height: Some(o.d[1] * M2FT),
                    sill: Some(if k == OpeningKind::Door { 0.0 } else { sill }),
                    dir,
                });
            }
        }
        let mut cats: Vec<String> = Vec::new();
        for ob in arr(v, "objects").into_iter().filter_map(surf) {
            if let Some(id) = &ob.id {
                if !seen_ids.insert(id.clone()) {
                    continue;
                }
            }
            let cat = ob.cat.clone().unwrap_or_else(|| "object".into());
            let xa = ob.plan_x();
            cats.push(cat.clone());
            level.furniture.push(RawFurniture {
                category: cat,
                center: ob.plan_center(),
                size: [ob.d[0] * M2FT, ob.d[1] * M2FT, ob.d[2] * M2FT],
                yaw_deg: xa[1].atan2(xa[0]).to_degrees(),
            });
        }
        let (poly, how) = room_polygon(&walls, &floors);
        if let Some(poly) = poly {
            room_no += 1;
            // Name: section label inside the room, else from furniture.
            let mut name = None;
            for sec in arr(v, "sections").into_iter().chain(arr(&root, "sections")) {
                let c = sec.get("center").and_then(dims);
                let inside = c.is_none_or(|c| point_in_poly([c[0] * M2FT, c[2] * M2FT], &poly));
                if inside {
                    if let Some(n) = sec.get("label").and_then(|l| l.as_str()).and_then(names::roomplan_label) {
                        name = Some(n);
                        break;
                    }
                }
            }
            if name.is_none() {
                let has = |c: &str| cats.iter().any(|x| x == c);
                let guess = if has("bed") {
                    Some("Bedroom")
                } else if has("toilet") || has("bathtub") {
                    Some("Bathroom")
                } else if has("stove") || has("oven") || has("refrigerator") || has("dishwasher") {
                    Some("Kitchen")
                } else if has("washerDryer") {
                    Some("Laundry")
                } else if has("sofa") || has("television") || has("fireplace") {
                    Some("Living Room")
                } else {
                    None
                };
                if let Some(g) = guess {
                    warnings.push(format!("Room {room_no} has no label in the scan; it was named \"{g}\" from its furniture."));
                    name = Some(g.to_string());
                }
            }
            if how != "floor polygon" && how != "walls" {
                warnings
                    .push(format!("The shape of room {room_no} was estimated from the {how} because its walls do not form a closed loop."));
            }
            level.rooms.push(RawRoom { name, poly, height: (wall_h > 0.0).then_some(wall_h) });
        } else if !walls.is_empty() || level.furniture.is_empty() {
            warnings.push(format!("Scan {} has too few walls to outline a room.", room_no + 1));
        }
        level.wall_height = (wall_h > 0.0).then_some(wall_h);
    }
    let any = levels.iter().any(|l| !l.1.is_empty());
    if !any {
        return Err(ImportError::NoGeometry { format: "RoomPlan JSON", detail: "the scan has no walls, doors, windows or objects".into() });
    }
    let base = floor_ys.iter().copied().fold(f64::MAX, f64::min);
    let mut lv: Vec<RawLevel> = levels
        .into_iter()
        .map(|(_, mut l)| {
            l.elevation -= base * M2FT;
            l
        })
        .collect();
    lv.sort_by(|a, b| a.elevation.total_cmp(&b.elevation));
    let raw = RawPlan { source: "roomplan".into(), units_note: "RoomPlan JSON, metres".into(), warnings, levels: lv };
    Ok(build::build(raw, &BuildOpts { detect_rooms: false, doorways_from_gaps: false, ..Default::default() }))
}
