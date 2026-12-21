//! Sweet Home 3D projects (.sh3d, a ZIP holding `Home.xml` since version 5.3)
//! or a bare `Home.xml`. Units are centimetres, y-down, angles in radians.

use roxmltree::{Document, Node, ParsingOptions};

use super::build::{self, BuildOpts, RawFurniture, RawLevel, RawOpening, RawPlan, RawRoom, RawWall};
use super::geom::*;
use super::model::{FloorPlan, OpeningKind};
use super::names;
use super::zip;
use super::ImportError;

const CM2FT: f64 = 1.0 / 30.48;

pub fn import_zip(bytes: &[u8]) -> Result<FloorPlan, ImportError> {
    match zip::find_read(bytes, |n| n == "home.xml") {
        Some(Ok((_, xml))) => import_xml(&xml),
        Some(Err(e)) => Err(ImportError::Malformed { format: "Sweet Home 3D", detail: e }),
        None => Err(ImportError::Malformed {
            format: "Sweet Home 3D",
            detail: "it has no Home.xml, which means it was saved by Sweet Home 3D older than 5.3. Open it in a current Sweet Home 3D and save it again".into(),
        }),
    }
}

fn f(n: &Node, k: &str) -> Option<f64> {
    n.attribute(k).and_then(|v| v.trim().parse().ok())
}

pub fn import_xml(bytes: &[u8]) -> Result<FloorPlan, ImportError> {
    let text = String::from_utf8_lossy(bytes);
    let doc = Document::parse_with_options(&text, ParsingOptions { allow_dtd: true, ..Default::default() })
        .map_err(|e| ImportError::Malformed { format: "Sweet Home 3D", detail: format!("Home.xml is invalid XML ({e})") })?;
    let home = doc.root_element();
    if home.tag_name().name() != "home" {
        return Err(ImportError::Malformed { format: "Sweet Home 3D", detail: "Home.xml has no <home> element".into() });
    }
    let default_h = f(&home, "wallHeight").unwrap_or(250.0);
    let mut levels: Vec<(String, RawLevel)> = Vec::new();
    for l in home.children().filter(|n| n.has_tag_name("level")) {
        let id = l.attribute("id").unwrap_or("").to_string();
        let name = l.attribute("name").unwrap_or("Level").to_string();
        levels.push((
            id,
            RawLevel {
                name,
                elevation: f(&l, "elevation").unwrap_or(0.0) * CM2FT,
                wall_height: Some(f(&l, "height").unwrap_or(default_h) * CM2FT),
                ..Default::default()
            },
        ));
    }
    if levels.is_empty() {
        levels.push((String::new(), RawLevel { name: "Level 1".into(), wall_height: Some(default_h * CM2FT), ..Default::default() }));
    }
    let lvl = |n: &Node| -> usize {
        let id = n.attribute("level").unwrap_or("");
        levels.iter().position(|l| l.0 == id).unwrap_or(0)
    };
    let mut warnings = Vec::new();
    let mut curved = 0;
    let mut adds: Vec<(usize, Item)> = Vec::new();
    enum Item {
        Wall(RawWall),
        Room(RawRoom),
        Open(RawOpening),
        Furn(RawFurniture),
    }
    for n in home.descendants().filter(|n| n.is_element()) {
        let li = lvl(&n);
        match n.tag_name().name() {
            "wall" => {
                let (Some(xs), Some(ys), Some(xe), Some(ye)) = (f(&n, "xStart"), f(&n, "yStart"), f(&n, "xEnd"), f(&n, "yEnd")) else {
                    continue;
                };
                if n.attribute("arcExtent").is_some() {
                    curved += 1;
                }
                adds.push((
                    li,
                    Item::Wall(RawWall {
                        a: [xs * CM2FT, ys * CM2FT],
                        b: [xe * CM2FT, ye * CM2FT],
                        thickness: f(&n, "thickness").unwrap_or(10.0) * CM2FT,
                        height: f(&n, "height").map(|h| h * CM2FT),
                    }),
                ));
            }
            "room" => {
                let poly: Vec<P> = n
                    .children()
                    .filter(|c| c.has_tag_name("point"))
                    .filter_map(|p| Some([f(&p, "x")? * CM2FT, f(&p, "y")? * CM2FT]))
                    .collect();
                if poly.len() >= 3 {
                    let name = n.attribute("name").map(|s| names::normalize_room_name(s).unwrap_or_else(|| s.to_string()));
                    adds.push((li, Item::Room(RawRoom { name, poly, height: None })));
                }
            }
            "doorOrWindow" => {
                let (Some(x), Some(y)) = (f(&n, "x"), f(&n, "y")) else { continue };
                let label = format!("{} {}", n.attribute("name").unwrap_or(""), n.attribute("catalogId").unwrap_or("")).to_lowercase();
                let elev = f(&n, "elevation").unwrap_or(0.0);
                let kind = if ["door", "porte", "t\u{fc}r", "puerta", "gate"].iter().any(|k| label.contains(k)) {
                    OpeningKind::Door
                } else if ["window", "fen\u{ea}tre", "fenetre", "fenster", "ventana"].iter().any(|k| label.contains(k)) {
                    OpeningKind::Window
                } else if elev < 30.0 {
                    OpeningKind::Door
                } else {
                    OpeningKind::Window
                };
                let ang = f(&n, "angle").unwrap_or(0.0);
                adds.push((
                    li,
                    Item::Open(RawOpening {
                        kind,
                        at: [x * CM2FT, y * CM2FT],
                        width: f(&n, "width").unwrap_or(80.0) * CM2FT,
                        height: f(&n, "height").map(|h| h * CM2FT),
                        sill: Some(if kind == OpeningKind::Door { 0.0 } else { elev * CM2FT }),
                        dir: Some([ang.cos(), ang.sin()]),
                    }),
                ));
            }
            "pieceOfFurniture" => {
                let (Some(x), Some(y)) = (f(&n, "x"), f(&n, "y")) else { continue };
                let label = format!("{} {}", n.attribute("name").unwrap_or(""), n.attribute("catalogId").unwrap_or(""));
                let cat = names::furniture_category(&label)
                    .map(|c| c.0.to_string())
                    .unwrap_or_else(|| n.attribute("name").unwrap_or("furniture").to_lowercase());
                adds.push((
                    li,
                    Item::Furn(RawFurniture {
                        category: cat,
                        center: [x * CM2FT, y * CM2FT],
                        size: [
                            f(&n, "width").unwrap_or(50.0) * CM2FT,
                            f(&n, "height").unwrap_or(80.0) * CM2FT,
                            f(&n, "depth").unwrap_or(50.0) * CM2FT,
                        ],
                        yaw_deg: f(&n, "angle").unwrap_or(0.0).to_degrees(),
                    }),
                ));
            }
            _ => {}
        }
    }
    for (li, it) in adds {
        let l = &mut levels[li].1;
        match it {
            Item::Wall(w) => l.walls.push(w),
            Item::Room(r) => l.rooms.push(r),
            Item::Open(o) => l.openings.push(o),
            Item::Furn(fu) => l.furniture.push(fu),
        }
    }
    if curved > 0 {
        warnings.push(format!("{curved} curved wall(s) were approximated as straight walls."));
    }
    let lv: Vec<RawLevel> = levels.into_iter().map(|l| l.1).filter(|l| !l.is_empty()).collect();
    if lv.is_empty() {
        return Err(ImportError::NoGeometry { format: "Sweet Home 3D", detail: "the home has no walls, rooms, doors or furniture".into() });
    }
    if lv.iter().all(|l| l.rooms.is_empty()) {
        warnings.push("The Sweet Home 3D plan has no rooms drawn, so rooms were found from the walls.".into());
    }
    let raw = RawPlan { source: "sweethome3d".into(), units_note: "Sweet Home 3D, centimetres".into(), warnings, levels: lv };
    Ok(build::build(raw, &BuildOpts { doorways_from_gaps: false, ..Default::default() }))
}
