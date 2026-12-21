//! Shared back end: importers fill a [`RawPlan`] (f64, feet, plan y-down) and
//! [`build`] turns it into a [`FloorPlan`]: detects rooms from walls when the
//! file has none, names rooms from text labels, pairs double-line walls,
//! attaches openings to walls and moves the origin to the min corner.

use super::arrange::{self, FaceOpts, Seg};
use super::geom::*;
use super::model::*;
use super::names;

#[derive(Clone, Debug, Default)]
pub struct RawRoom {
    pub name: Option<String>,
    pub poly: Vec<P>,
    pub height: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct RawWall {
    pub a: P,
    pub b: P,
    pub thickness: f64,
    pub height: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct RawOpening {
    pub kind: OpeningKind,
    pub at: P,
    pub width: f64,
    pub height: Option<f64>,
    pub sill: Option<f64>,
    /// Wall direction at the opening, when known.
    pub dir: Option<P>,
}

/// Door/window drawing (block or loose geometry) still to be measured against walls.
#[derive(Clone, Debug)]
pub struct Symbol {
    pub kind: OpeningKind,
    pub pts: Vec<P>,
    /// Along-wall direction when known (a block's local x axis, by CAD convention).
    pub dir: Option<P>,
}

#[derive(Clone, Debug)]
pub struct Label {
    pub text: String,
    pub at: P,
}

#[derive(Clone, Debug)]
pub struct RawFurniture {
    pub category: String,
    pub center: P,
    pub size: [f64; 3],
    pub yaw_deg: f64,
}

#[derive(Clone, Debug, Default)]
pub struct RawLevel {
    pub name: String,
    pub elevation: f64,
    /// Wall face lines / single-line walls (no known thickness).
    pub face_lines: Vec<Seg>,
    /// Centreline walls with known thickness.
    pub walls: Vec<RawWall>,
    /// Extra lines used only to find rooms and measure symbols (for example
    /// IFC wall outlines), never turned into walls themselves.
    pub aux_lines: Vec<Seg>,
    pub rooms: Vec<RawRoom>,
    pub labels: Vec<Label>,
    pub openings: Vec<RawOpening>,
    pub symbols: Vec<Symbol>,
    pub furniture: Vec<RawFurniture>,
    /// Default wall/ceiling height for this level.
    pub wall_height: Option<f64>,
}

impl RawLevel {
    pub fn is_empty(&self) -> bool {
        self.face_lines.is_empty()
            && self.walls.is_empty()
            && self.rooms.is_empty()
            && self.openings.is_empty()
            && self.symbols.is_empty()
            && self.furniture.is_empty()
    }
}

#[derive(Clone, Debug, Default)]
pub struct RawPlan {
    pub source: String,
    pub units_note: String,
    pub warnings: Vec<String>,
    pub levels: Vec<RawLevel>,
}

#[derive(Clone, Copy, Debug)]
pub struct BuildOpts {
    /// Find rooms as closed regions of walls when a level has no explicit rooms.
    pub detect_rooms: bool,
    /// Snapping tolerance in feet.
    pub tol: f64,
    /// Treat straight wall gaps (up to 4.5 ft) as doorways.
    pub doorways_from_gaps: bool,
}

impl Default for BuildOpts {
    fn default() -> Self {
        BuildOpts { detect_rooms: true, tol: 0.22, doorways_from_gaps: true }
    }
}

fn line_dir(s: &Seg) -> P {
    norm(sub(s.1, s.0))
}

/// Measures a door/window drawing against the wall line it sits in.
///
/// Candidate lines must be parallel to the symbol's direction (when known),
/// and their extent must reach the symbol's span (so jamb ends and walls
/// across a hallway are not picked). The perpendicular distance decides.
fn opening_from_symbol(sym: &Symbol, lines: &[Seg]) -> Option<RawOpening> {
    let bb = bbox(&sym.pts)?;
    let c = [(bb[0] + bb[2]) * 0.5, (bb[1] + bb[3]) * 0.5];
    let (bw, bh) = (bb[2] - bb[0], bb[3] - bb[1]);
    let diag = (bw * bw + bh * bh).sqrt();
    let dirs: Vec<P> = match sym.dir {
        Some(d) => vec![norm(d)],
        None if bw > bh * 1.5 => vec![[1.0, 0.0]],
        None if bh > bw * 1.5 => vec![[0.0, 1.0]],
        None => vec![[1.0, 0.0], [0.0, 1.0]],
    };
    let sin10 = 10f64.to_radians().sin();
    let mut best: Option<(f64, &Seg, P, f64, f64)> = None;
    for s in lines {
        let l = dist(s.0, s.1);
        if l < 0.3 {
            continue;
        }
        let u = line_dir(s);
        if !dirs.iter().any(|d| cross(*d, u).abs() < sin10) {
            continue;
        }
        let perp_d = cross(u, sub(c, s.0)).abs();
        if perp_d > diag.max(1.5) + 0.25 {
            continue;
        }
        let mut lo = f64::MAX;
        let mut hi = f64::MIN;
        for p in &sym.pts {
            let t = dot(sub(*p, s.0), u);
            lo = lo.min(t);
            hi = hi.max(t);
        }
        // The line's extent [0, l] must come within 1 ft of the symbol span.
        if hi < -1.0 || lo > l + 1.0 {
            continue;
        }
        if best.as_ref().is_none_or(|b| perp_d < b.0 - 1e-9) {
            best = Some((perp_d, s, u, lo, hi));
        }
    }
    let (at, width, dir) = match best {
        Some((_, s, u, lo, hi)) => (add(s.0, mul(u, (lo + hi) * 0.5)), hi - lo, Some(u)),
        None => (c, bw.max(bh), sym.dir.map(norm)),
    };
    if !(0.8..=20.0).contains(&width) {
        return None;
    }
    Some(RawOpening { kind: sym.kind, at, width, height: None, sill: None, dir })
}

struct LevelOut {
    name: String,
    elevation: f64,
    rooms: Vec<(RawRoom, Option<String>)>,
    walls: Vec<RawWall>,
    openings: Vec<(RawOpening, Option<usize>)>,
    furniture: Vec<RawFurniture>,
}

fn build_level(mut l: RawLevel, o: &BuildOpts, warn: &mut Vec<String>, multi: bool) -> LevelOut {
    let tag = if multi { format!(" on {}", l.name) } else { String::new() };
    let mut lines: Vec<Seg> = l.face_lines.clone();
    lines.extend(l.walls.iter().map(|w| (w.a, w.b)));
    lines.extend(l.aux_lines.iter().copied());

    // Door/window symbols.
    let mut dropped = 0;
    for s in std::mem::take(&mut l.symbols) {
        match opening_from_symbol(&s, &lines) {
            Some(op) => l.openings.push(op),
            None => dropped += 1,
        }
    }
    if dropped > 0 {
        warn.push(format!("{dropped} door or window symbol(s){tag} could not be measured and were skipped."));
    }
    for op in &mut l.openings {
        if op.dir.is_none() {
            op.dir = lines
                .iter()
                .filter(|s| dist(s.0, s.1) > 0.5)
                .map(|s| (s, seg_dist(op.at, s.0, s.1).0))
                .filter(|x| x.1 < 2.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|x| line_dir(x.0));
        }
    }

    // Rooms from walls. Outlines (aux lines) replace centrelines when present:
    // a centreline inside a thin outline would snap the outline away.
    let det_lines: Vec<Seg> =
        if l.aux_lines.is_empty() { lines.clone() } else { l.face_lines.iter().chain(l.aux_lines.iter()).copied().collect() };
    if l.rooms.is_empty() && o.detect_rooms && !det_lines.is_empty() {
        let mut segs = det_lines.clone();
        for op in &l.openings {
            if let Some(u) = op.dir {
                segs.extend(arrange::bridge_opening(&det_lines, op.at, u, op.width));
            }
        }
        let fix = arrange::close_gaps(&segs, o.tol, 4.5, 0.75);
        segs.extend(fix.added.iter().copied());
        if o.doorways_from_gaps && !fix.doorways.is_empty() {
            let mut made: Vec<RawOpening> = Vec::new();
            for d in &fix.doorways {
                let m = mid(d.0, d.1);
                let w = dist(d.0, d.1);
                if w < 1.5 {
                    continue;
                }
                if l.openings.iter().any(|op| dist(op.at, m) < (op.width * 0.5).max(1.5)) {
                    continue;
                }
                if let Some(prev) = made.iter_mut().find(|p| dist(p.at, m) < 1.6 && (p.width - w).abs() < 1.0) {
                    prev.at = mid(prev.at, m);
                    prev.width = (prev.width + w) * 0.5;
                    continue;
                }
                made.push(RawOpening { kind: OpeningKind::Door, at: m, width: w, height: None, sill: Some(0.0), dir: Some(line_dir(d)) });
            }
            if !made.is_empty() {
                warn.push(format!("{} wall gap(s){tag} without a door symbol were treated as doorways.", made.len()));
                l.openings.extend(made);
            }
        }
        let faces = arrange::find_faces(&segs, &FaceOpts { tol: o.tol, ..Default::default() });
        if faces.is_empty() {
            warn.push(format!(
                "No closed rooms could be found in the walls{tag}. Walls may have gaps wider than 4.5 ft, or the drawing may not contain walls."
            ));
        }
        l.rooms = faces.into_iter().map(|f| RawRoom { name: None, poly: f.poly, height: None }).collect();
    }

    // Label rooms.
    let areas: Vec<f64> = l.rooms.iter().map(|r| area(&r.poly)).collect();
    let mut per_room: Vec<Vec<&str>> = vec![Vec::new(); l.rooms.len()];
    for lab in &l.labels {
        let hit = l
            .rooms
            .iter()
            .enumerate()
            .filter(|(_, r)| point_in_poly(lab.at, &r.poly))
            .min_by(|a, b| areas[a.0].total_cmp(&areas[b.0]))
            .map(|x| x.0);
        if let Some(i) = hit {
            per_room[i].push(lab.text.as_str());
        }
    }
    let mut rooms: Vec<(RawRoom, Option<String>)> = Vec::new();
    for (i, mut r) in l.rooms.into_iter().enumerate() {
        let mut best: Option<(i32, String)> = None;
        let mut hint: Option<String> = None;
        for t in &per_room[i] {
            for line in t.lines().map(str::trim).filter(|s| !s.is_empty()) {
                if names::is_dims_like(line) {
                    if hint.is_none() && names::parse_dims_ft(line).is_some() {
                        hint = Some(line.to_string());
                    }
                    continue;
                }
                if let Some(n) = names::normalize_room_name(line) {
                    let sc = names::name_score(&n);
                    if best.as_ref().is_none_or(|b| sc > b.0) {
                        best = Some((sc, n));
                    }
                }
            }
        }
        if r.name.as_deref().is_none_or(|n| n.trim().is_empty()) {
            r.name = best.map(|b| b.1);
        }
        if let (Some(h), Some(bb)) = (&hint, bbox(&r.poly)) {
            if let Some((a, b)) = names::parse_dims_ft(h) {
                let (mut m1, mut m2) = (bb[2] - bb[0], bb[3] - bb[1]);
                let (mut h1, mut h2) = (a, b);
                if m1 > m2 {
                    std::mem::swap(&mut m1, &mut m2);
                }
                if h1 > h2 {
                    std::mem::swap(&mut h1, &mut h2);
                }
                let off = ((m1 - h1).abs() / h1).max((m2 - h2).abs() / h2);
                if off > 0.25 {
                    warn.push(format!(
                        "Room {} is labelled {} but measures {:.1} x {:.1} ft as drawn.",
                        r.name.as_deref().map(|n| format!("\"{n}\"")).unwrap_or_else(|| "(unnamed)".into()),
                        h,
                        bb[2] - bb[0],
                        bb[3] - bb[1]
                    ));
                }
            }
        }
        rooms.push((r, hint));
    }

    // Walls.
    let mut walls = std::mem::take(&mut l.walls);
    for w in arrange::pair_walls(&l.face_lines, 0.15, 1.6, 1.5) {
        walls.push(RawWall { a: w.a, b: w.b, thickness: w.thickness, height: l.wall_height });
    }
    for w in &mut walls {
        if w.height.is_none() {
            w.height = l.wall_height;
        }
    }
    let wall_h = median(&walls.iter().filter_map(|w| w.height).collect::<Vec<_>>()).or(l.wall_height);
    for (r, _) in &mut rooms {
        if r.height.is_none() {
            r.height = wall_h;
        }
    }

    // Openings onto walls.
    let mut openings = Vec::new();
    for mut op in l.openings {
        // Distance to the wall's line; the opening may sit in a gap just past
        // the end of a wall piece (walls are often broken at doorways).
        let best = walls
            .iter()
            .enumerate()
            .filter_map(|(i, w)| {
                let l = dist(w.a, w.b);
                if l < 1e-6 {
                    return None;
                }
                let u = mul(sub(w.b, w.a), 1.0 / l);
                let rel = sub(op.at, w.a);
                let along = dot(rel, u);
                let perp_d = cross(u, rel).abs();
                let outside = (-along).max(along - l).max(0.0);
                let ok = perp_d <= (w.thickness * 0.5 + 0.75).max(1.5) && outside <= op.width * 0.5 + 0.5;
                ok.then_some((i, perp_d + outside, perp_d, along))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let idx = best.map(|(i, _, perp_d, along)| {
            let w = &walls[i];
            if perp_d <= w.thickness * 0.5 + 0.75 {
                let u = norm(sub(w.b, w.a));
                op.at = add(w.a, mul(u, along));
            }
            i
        });
        if op.kind == OpeningKind::Door && op.sill.is_none() {
            op.sill = Some(0.0);
        }
        openings.push((op, idx));
    }
    LevelOut { name: l.name, elevation: l.elevation, rooms, walls, openings, furniture: l.furniture }
}

fn f2(p: P, o: P) -> [f32; 2] {
    [(p[0] - o[0]) as f32, (p[1] - o[1]) as f32]
}

/// Builds the final plan. Never fails; callers check [`FloorPlan`] emptiness.
pub fn build(raw: RawPlan, o: &BuildOpts) -> FloorPlan {
    let mut warnings = raw.warnings;
    let multi = raw.levels.len() > 1;
    let mut levels: Vec<LevelOut> = raw.levels.into_iter().map(|l| build_level(l, o, &mut warnings, multi)).collect();
    levels.sort_by(|a, b| a.elevation.total_cmp(&b.elevation));

    // Origin at the min corner of everything.
    let mut pts: Vec<P> = Vec::new();
    for l in &levels {
        for (r, _) in &l.rooms {
            pts.extend(r.poly.iter().copied());
        }
        for w in &l.walls {
            pts.push(w.a);
            pts.push(w.b);
        }
    }
    if pts.is_empty() {
        for l in &levels {
            pts.extend(l.openings.iter().map(|o| o.0.at));
            pts.extend(l.furniture.iter().map(|f| f.center));
        }
    }
    let origin = bbox(&pts).map(|b| [b[0], b[1]]).unwrap_or([0.0, 0.0]);
    let base_elev = levels.first().map(|l| l.elevation).unwrap_or(0.0);

    // Names: "Room N" for unnamed, de-duplicate repeats.
    let mut counter = 0;
    let mut used: Vec<String> = Vec::new();
    let mut out_levels = Vec::new();
    for l in levels {
        let mut rooms = Vec::new();
        // Stable reading order: top-to-bottom, left-to-right.
        let mut rs = l.rooms;
        rs.sort_by(|a, b| {
            let ba = bbox(&a.0.poly).unwrap_or([0.0; 4]);
            let bb = bbox(&b.0.poly).unwrap_or([0.0; 4]);
            ((ba[1] / 2.0).round()).total_cmp(&((bb[1] / 2.0).round())).then(ba[0].total_cmp(&bb[0]))
        });
        for (r, hint) in rs {
            let name = match r.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(n) => {
                    let mut n = n.to_string();
                    if used.iter().any(|u| u.eq_ignore_ascii_case(&n)) {
                        let mut k = 2;
                        while used.iter().any(|u| u.eq_ignore_ascii_case(&format!("{n} {k}"))) {
                            k += 1;
                        }
                        n = format!("{n} {k}");
                    }
                    n
                }
                None => loop {
                    counter += 1;
                    let n = format!("Room {counter}");
                    if !used.iter().any(|u| u.eq_ignore_ascii_case(&n)) {
                        break n;
                    }
                },
            };
            used.push(name.clone());
            let kind = names::guess_kind(&name);
            rooms.push(Room {
                kind,
                name,
                polygon_ft: r.poly.iter().map(|p| f2(*p, origin)).collect(),
                height_ft: r.height.map(|h| h as f32),
                dimension_hint: hint,
            });
        }
        out_levels.push(Level {
            name: l.name,
            elevation_ft: (l.elevation - base_elev) as f32,
            rooms,
            walls: l
                .walls
                .iter()
                .map(|w| Wall {
                    a: f2(w.a, origin),
                    b: f2(w.b, origin),
                    thickness_ft: w.thickness as f32,
                    height_ft: w.height.map(|h| h as f32),
                })
                .collect(),
            openings: l
                .openings
                .iter()
                .map(|(op, wi)| Opening {
                    kind: op.kind,
                    at: f2(op.at, origin),
                    width_ft: op.width as f32,
                    height_ft: op.height.map(|h| h as f32),
                    sill_ft: op.sill.map(|s| s as f32),
                    wall: *wi,
                })
                .collect(),
            furniture: l
                .furniture
                .iter()
                .map(|f| Furniture {
                    category: f.category.clone(),
                    center_ft: f2(f.center, origin),
                    size_ft: [f.size[0] as f32, f.size[1] as f32, f.size[2] as f32],
                    yaw_deg: f.yaw_deg as f32,
                })
                .collect(),
        });
    }
    if out_levels.iter().all(|l| l.rooms.is_empty())
        && out_levels.iter().any(|l| !l.walls.is_empty())
        && !warnings.iter().any(|w| w.starts_with("No closed rooms"))
    {
        warnings.push("The plan has walls but no rooms were found.".into());
    }
    FloorPlan { source: raw.source, units_note: raw.units_note, levels: out_levels, warnings }
}

/// True when the plan has nothing usable at all.
pub fn plan_is_empty(p: &FloorPlan) -> bool {
    p.levels.iter().all(|l| l.rooms.is_empty() && l.walls.is_empty() && l.openings.is_empty() && l.furniture.is_empty())
}
