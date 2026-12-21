//! JSON plans: GeoJSON (including IMDF-style indoor units), simple room
//! lists, and this crate's own `FloorPlan` JSON.

use serde_json::Value;

use super::build::{self, BuildOpts, RawLevel, RawOpening, RawPlan, RawRoom};
use super::geom::*;
use super::model::{FloorPlan, OpeningKind};
use super::names;
use super::ImportError;

fn unit_factor(u: &str) -> Option<f64> {
    Some(match u.trim().to_lowercase().as_str() {
        "ft" | "feet" | "foot" => 1.0,
        "in" | "inch" | "inches" => 1.0 / 12.0,
        "m" | "meter" | "metre" | "meters" | "metres" => 3.280_84,
        "cm" | "centimeters" | "centimetres" => 1.0 / 30.48,
        "mm" | "millimeters" | "millimetres" => 1.0 / 304.8,
        _ => return None,
    })
}

fn name_of(props: &Value) -> Option<String> {
    for k in ["name", "Name", "room", "label", "title", "alt_name"] {
        match props.get(k) {
            Some(Value::String(s)) if !s.trim().is_empty() => return Some(s.trim().to_string()),
            Some(Value::Object(o)) => {
                if let Some(s) = o.get("en").or_else(|| o.values().next()).and_then(|v| v.as_str()) {
                    return Some(s.to_string());
                }
            }
            _ => {}
        }
    }
    None
}

fn ring(v: &Value) -> Vec<P> {
    v.as_array().map(|a| a.iter().filter_map(|p| Some([p.get(0)?.as_f64()?, p.get(1)?.as_f64()?])).collect()).unwrap_or_default()
}

/// GeoJSON FeatureCollection / Feature / bare geometry.
pub fn import_geojson(bytes: &[u8]) -> Result<FloorPlan, ImportError> {
    let root: Value = serde_json::from_slice(bytes)
        .map_err(|e| ImportError::Malformed { format: "GeoJSON", detail: format!("the JSON is invalid ({e})") })?;
    let feats: Vec<Value> = match root.get("type").and_then(|t| t.as_str()) {
        Some("FeatureCollection") => root.get("features").and_then(|f| f.as_array()).cloned().unwrap_or_default(),
        Some("Feature") => vec![root.clone()],
        _ => vec![serde_json::json!({"type": "Feature", "geometry": root, "properties": {}})],
    };
    struct F {
        poly: Vec<P>,
        name: Option<String>,
        cat: Option<String>,
        level: String,
        height: Option<f64>,
    }
    let mut rooms: Vec<F> = Vec::new();
    let mut lines: Vec<(OpeningKind, Vec<P>, String)> = Vec::new();
    for f in &feats {
        let props = f.get("properties").cloned().unwrap_or(Value::Null);
        let level = ["level", "level_id", "floor", "storey", "story"]
            .iter()
            .find_map(|k| props.get(*k).map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())))
            .unwrap_or_default();
        let cat = props
            .get("category")
            .or_else(|| props.get("type"))
            .or_else(|| props.get("room_type"))
            .and_then(|v| v.as_str())
            .map(String::from);
        let Some(g) = f.get("geometry") else { continue };
        let gt = g.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let coords = g.get("coordinates").cloned().unwrap_or(Value::Null);
        let polys: Vec<Vec<P>> = match gt {
            "Polygon" => coords.get(0).map(ring).into_iter().collect(),
            "MultiPolygon" => coords.as_array().map(|a| a.iter().filter_map(|p| p.get(0).map(ring)).collect()).unwrap_or_default(),
            "LineString" => {
                let c = cat.as_deref().unwrap_or("").to_lowercase();
                let k = if c.contains("window") {
                    Some(OpeningKind::Window)
                } else if c.contains("door") || c.contains("opening") || c.contains("entr") {
                    Some(OpeningKind::Door)
                } else {
                    None
                };
                if let Some(k) = k {
                    lines.push((k, ring(&coords), level.clone()));
                }
                vec![]
            }
            _ => vec![],
        };
        let height = props.get("height").and_then(|v| v.as_f64());
        for mut p in polys {
            if p.len() > 1 && p.first() == p.last() {
                p.pop();
            }
            if p.len() >= 3 {
                rooms.push(F { poly: p, name: name_of(&props), cat: cat.clone(), level: level.clone(), height });
            }
        }
    }
    if rooms.is_empty() {
        return Err(ImportError::NoGeometry { format: "GeoJSON", detail: "it has no Polygon or MultiPolygon features".into() });
    }
    let all: Vec<P> = rooms.iter().flat_map(|r| r.poly.iter().copied()).collect();
    let bb = bbox(&all).unwrap_or([0.0; 4]);
    let geographic =
        bb[0] >= -180.0 && bb[2] <= 180.0 && bb[1] >= -90.0 && bb[3] <= 90.0 && (bb[2] - bb[0]) < 0.05 && (bb[3] - bb[1]) < 0.05;
    let mut warnings = Vec::new();
    let declared = root.get("units").or_else(|| root.get("unit")).and_then(|u| u.as_str()).and_then(unit_factor);
    let (lon0, lat0) = ((bb[0] + bb[2]) * 0.5, (bb[1] + bb[3]) * 0.5);
    let (tf, note): (Box<dyn Fn(P) -> P>, String) = if geographic && declared.is_none() {
        let kx = lat0.to_radians().cos() * 111_320.0 * 3.280_84;
        let ky = 110_574.0 * 3.280_84;
        (Box::new(move |p: P| [(p[0] - lon0) * kx, -(p[1] - lat0) * ky]), "GeoJSON longitude/latitude, projected to local feet".into())
    } else {
        let f = declared.unwrap_or_else(|| {
            warnings.push("The GeoJSON has projected coordinates without a declared unit, so metres were assumed.".into());
            3.280_84
        });
        (
            Box::new(move |p: P| [p[0] * f, -p[1] * f]),
            if declared.is_some() { "GeoJSON with declared units".into() } else { "GeoJSON projected coordinates, assumed metres".into() },
        )
    };
    let mut level_keys: Vec<String> = rooms.iter().map(|r| r.level.clone()).collect();
    level_keys.sort_by(|a, b| match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => x.total_cmp(&y),
        _ => a.cmp(b),
    });
    level_keys.dedup();
    let mut levels: Vec<RawLevel> = level_keys
        .iter()
        .enumerate()
        .map(|(i, k)| RawLevel {
            name: if k.is_empty() { format!("Level {}", i + 1) } else { format!("Level {}", k.trim_matches('"')) },
            elevation: i as f64 * 10.0,
            ..Default::default()
        })
        .collect();
    for r in rooms {
        let li = level_keys.iter().position(|k| *k == r.level).unwrap_or(0);
        let name = r
            .name
            .as_deref()
            .and_then(names::normalize_room_name)
            .or(r.name.clone())
            .or_else(|| r.cat.as_deref().filter(|c| names::guess_kind(c).is_some()).and_then(names::normalize_room_name));
        levels[li].rooms.push(RawRoom {
            name,
            poly: r.poly.iter().map(|p| tf(*p)).collect(),
            height: r.height.map(|h| h * declared.unwrap_or(3.280_84)),
        });
    }
    for (k, pts, lvl) in lines {
        if pts.len() >= 2 {
            let li = level_keys.iter().position(|x| *x == lvl).unwrap_or(0);
            let (a, b) = (tf(pts[0]), tf(pts[pts.len() - 1]));
            levels[li].openings.push(RawOpening {
                kind: k,
                at: mid(a, b),
                width: dist(a, b),
                height: None,
                sill: None,
                dir: Some(norm(sub(b, a))),
            });
        }
    }
    if levels.len() > 1 {
        warnings.push("GeoJSON levels have no elevations; they were stacked 10 ft apart.".into());
    }
    let raw = RawPlan { source: "geojson".into(), units_note: note, warnings, levels };
    Ok(build::build(raw, &BuildOpts { detect_rooms: false, ..Default::default() }))
}

/// `{ "units": "ft", "rooms": [ { "name", "w", "d", "h", "x", "y" } | { "name", "polygon": [[x,y],...] } ] }`
/// or a bare array of such rooms. Also accepts width/depth/length/height spellings.
pub fn import_room_list(bytes: &[u8]) -> Result<FloorPlan, ImportError> {
    let root: Value = serde_json::from_slice(bytes)
        .map_err(|e| ImportError::Malformed { format: "JSON", detail: format!("the JSON is invalid ({e})") })?;
    let (rooms, units) = match &root {
        Value::Array(a) => (a.clone(), None),
        _ => (
            root.get("rooms").and_then(|r| r.as_array()).cloned().unwrap_or_default(),
            root.get("units").or_else(|| root.get("unit")).and_then(|u| u.as_str()).map(String::from),
        ),
    };
    let mut warnings = Vec::new();
    let f = match units.as_deref() {
        Some(u) => unit_factor(u).ok_or_else(|| ImportError::Malformed {
            format: "JSON",
            detail: format!("the unit \"{u}\" is not one of ft, in, m, cm or mm"),
        })?,
        None => {
            warnings.push("The room list does not say its units, so feet were assumed.".into());
            1.0
        }
    };
    let num = |r: &Value, ks: &[&str]| ks.iter().find_map(|k| r.get(*k).and_then(|v| v.as_f64()));
    let mut level = RawLevel { name: "Level 1".into(), ..Default::default() };
    let mut cursor = 0.0;
    let mut placed = false;
    for (i, r) in rooms.iter().enumerate() {
        let name = r.get("name").and_then(|v| v.as_str()).map(|n| names::normalize_room_name(n).unwrap_or_else(|| n.to_string()));
        let h = num(r, &["h", "height"]).map(|v| v * f);
        let poly: Vec<P> = if let Some(p) = r.get("polygon").or_else(|| r.get("points")) {
            ring(p).into_iter().map(|q| mul(q, f)).collect()
        } else if let (Some(w), Some(d)) = (num(r, &["w", "width"]), num(r, &["d", "depth", "length"])) {
            let (x, y) = match (num(r, &["x"]), num(r, &["y"])) {
                (Some(x), Some(y)) => (x * f, y * f),
                _ => {
                    placed = true;
                    let x = cursor;
                    cursor += w * f + 1.0;
                    (x, 0.0)
                }
            };
            let (w, d) = (w * f, d * f);
            vec![[x, y], [x + w, y], [x + w, y + d], [x, y + d]]
        } else {
            warnings.push(format!("Room {} has neither a polygon nor w and d, so it was skipped.", i + 1));
            continue;
        };
        if poly.len() >= 3 {
            level.rooms.push(RawRoom { name, poly, height: h });
        }
    }
    if level.rooms.is_empty() {
        return Err(ImportError::NoGeometry { format: "JSON", detail: "the room list has no rooms with sizes".into() });
    }
    if placed {
        warnings.push("Rooms without x and y were laid out side by side.".into());
    }
    let raw = RawPlan {
        source: "json".into(),
        units_note: format!("room list in {}", units.unwrap_or_else(|| "feet (assumed)".into())),
        warnings,
        levels: vec![level],
    };
    Ok(build::build(raw, &BuildOpts { detect_rooms: false, ..Default::default() }))
}

/// This crate's own serialized [`FloorPlan`].
pub fn import_native(bytes: &[u8]) -> Result<FloorPlan, ImportError> {
    serde_json::from_slice::<FloorPlan>(bytes)
        .map_err(|e| ImportError::Malformed { format: "floor plan JSON", detail: format!("it does not match the FloorPlan layout ({e})") })
}
