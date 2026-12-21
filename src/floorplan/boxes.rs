//! Conversion to Twinhaus-style axis-aligned room boxes.
//!
//! The plan is first rotated so its dominant wall direction is axis aligned,
//! then each room polygon is replaced by its best-fit axis-aligned rectangle.
//! Openings within about a foot of a room's outline are attached to the
//! nearest box wall: `back` (y = min), `front` (y = max), `left` (x = min),
//! `right` (x = max). `along` is measured from the wall's start (x = min for
//! back/front, y = min for left/right) to the opening centre.

use serde::{Deserialize, Serialize};

use super::geom::{self, P};
use super::model::{FloorPlan, OpeningKind};

/// A door or window on one wall of a [`RoomBox`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct WallItem {
    /// "left" | "right" | "back" | "front".
    pub wall: String,
    /// Distance along the wall to the item centre, ft.
    pub along: f32,
    pub width: f32,
    pub height: f32,
    /// Bottom of the item above the floor, ft (0 for doors).
    pub sill: f32,
}

impl WallItem {
    /// Twinhaus `at: [along_ft, center_y_ft]`.
    pub fn at(&self) -> [f32; 2] {
        [self.along, self.sill + self.height * 0.5]
    }
}

/// Furniture inside a [`RoomBox`], in room-local coordinates.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BoxFurniture {
    pub category: String,
    /// Footprint centre relative to the box's min corner, ft.
    pub at: [f32; 2],
    /// `[width, height, depth]`, ft.
    pub size: [f32; 3],
    /// Plan rotation, degrees from +x toward +y, in the aligned frame.
    pub yaw_deg: f32,
}

/// An axis-aligned room for the app.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RoomBox {
    pub name: String,
    pub kind: Option<String>,
    /// Level name and elevation (ft), so multi-storey plans can be stacked.
    pub level: String,
    pub elevation_ft: f32,
    /// Min corner in the (aligned) plan, ft.
    pub origin_ft: [f32; 2],
    /// x extent, ft.
    pub w: f32,
    /// y extent (depth), ft.
    pub d: f32,
    /// Wall height, ft.
    pub h: f32,
    pub doors: Vec<WallItem>,
    pub windows: Vec<WallItem>,
    pub furniture: Vec<BoxFurniture>,
    /// The polygon was not a rectangle: the symmetric difference between
    /// polygon and box is more than 8% of the polygon's area.
    pub irregular: bool,
    /// The original outline relative to `origin_ft` (useful for irregular rooms).
    pub polygon_local: Vec<[f32; 2]>,
    /// Degrees the whole plan was rotated to make walls axis aligned (same for every box).
    pub plan_rotation_deg: f32,
}

/// Tunables for [`to_room_boxes_with`].
#[derive(Clone, Copy, Debug)]
pub struct BoxOptions {
    /// Wall height when neither the room nor its level knows one.
    pub default_height_ft: f32,
    /// Max distance from an opening to a room outline (plus half the wall thickness).
    pub edge_tolerance_ft: f32,
    /// Rotate the plan to its dominant wall direction first.
    pub align: bool,
}

impl Default for BoxOptions {
    fn default() -> Self {
        BoxOptions { default_height_ft: 8.0, edge_tolerance_ft: 1.0, align: true }
    }
}

fn p64(p: [f32; 2]) -> P {
    [p[0] as f64, p[1] as f64]
}

/// Dominant wall direction of the plan, degrees in (-45, 45].
pub fn dominant_angle_deg(plan: &FloorPlan) -> Option<f32> {
    let mut dirs: Vec<P> = Vec::new();
    for l in &plan.levels {
        for w in &l.walls {
            dirs.push(geom::sub(p64(w.b), p64(w.a)));
        }
    }
    if dirs.is_empty() {
        for r in plan.rooms() {
            let n = r.polygon_ft.len();
            for i in 0..n {
                dirs.push(geom::sub(p64(r.polygon_ft[(i + 1) % n]), p64(r.polygon_ft[i])));
            }
        }
    }
    geom::dominant_angle(dirs).map(|a| a.to_degrees() as f32)
}

/// Rotates the plan in place so walls are axis aligned and moves the origin
/// back to the min corner. Returns the rotation applied in degrees (0 if none).
pub fn align_plan(plan: &mut FloorPlan) -> f32 {
    let Some(a) = dominant_angle_deg(plan) else { return 0.0 };
    if a.abs() < 0.25 {
        return 0.0;
    }
    let rad = -(a as f64).to_radians();
    let rot = |p: &mut [f32; 2]| {
        let q = geom::rotate(p64(*p), rad);
        *p = [q[0] as f32, q[1] as f32];
    };
    for l in &mut plan.levels {
        for r in &mut l.rooms {
            r.polygon_ft.iter_mut().for_each(rot);
        }
        for w in &mut l.walls {
            rot(&mut w.a);
            rot(&mut w.b);
        }
        for o in &mut l.openings {
            rot(&mut o.at);
        }
        for f in &mut l.furniture {
            rot(&mut f.center_ft);
            f.yaw_deg -= a;
        }
    }
    // Re-origin.
    let mut mn = [f32::MAX, f32::MAX];
    for l in &plan.levels {
        for p in l.rooms.iter().flat_map(|r| r.polygon_ft.iter()).chain(l.walls.iter().flat_map(|w| [&w.a, &w.b])) {
            mn[0] = mn[0].min(p[0]);
            mn[1] = mn[1].min(p[1]);
        }
    }
    if mn[0] < f32::MAX {
        let sh = |p: &mut [f32; 2]| {
            p[0] -= mn[0];
            p[1] -= mn[1];
        };
        for l in &mut plan.levels {
            for r in &mut l.rooms {
                r.polygon_ft.iter_mut().for_each(sh);
            }
            for w in &mut l.walls {
                sh(&mut w.a);
                sh(&mut w.b);
            }
            for o in &mut l.openings {
                sh(&mut o.at);
            }
            for f in &mut l.furniture {
                sh(&mut f.center_ft);
            }
        }
    }
    -a
}

/// Best-fit axis-aligned rectangle: the bounding box when it is close, else
/// the rectangle (with sides on polygon coordinates) of maximum overlap
/// (intersection over union). Returns the rect and the symmetric difference / area.
fn best_rect(poly: &[P]) -> ([f64; 4], f64) {
    let ap = geom::area(poly);
    let bb = geom::bbox(poly).unwrap_or([0.0; 4]);
    let abb = (bb[2] - bb[0]) * (bb[3] - bb[1]);
    if ap <= 1e-9 {
        return (bb, 0.0);
    }
    if abb <= ap * 1.08 {
        return (bb, (abb - ap).max(0.0) / ap);
    }
    let coords = |k: usize| -> Vec<f64> {
        let mut v: Vec<f64> = poly.iter().map(|p| p[k]).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        v.dedup_by(|a, b| (*a - *b).abs() < 0.05);
        if v.len() > 16 {
            let n = v.len();
            v = (0..16).map(|i| v[i * (n - 1) / 15]).collect();
        }
        v
    };
    let (xs, ys) = (coords(0), coords(1));
    let mut best = (bb, -1.0, abb - ap);
    for i in 0..xs.len() {
        for j in i + 1..xs.len() {
            for k in 0..ys.len() {
                for l in k + 1..ys.len() {
                    let r = [xs[i], ys[k], xs[j], ys[l]];
                    let ar = (r[2] - r[0]) * (r[3] - r[1]);
                    let inter = geom::area(&geom::clip_rect(poly, r));
                    let union = ap + ar - inter;
                    let iou = if union > 0.0 { inter / union } else { 0.0 };
                    if iou > best.1 + 1e-9 {
                        best = (r, iou, union - inter);
                    }
                }
            }
        }
    }
    (best.0, best.2 / ap)
}

/// Converts with default options.
pub fn to_room_boxes(plan: &FloorPlan) -> Vec<RoomBox> {
    to_room_boxes_with(plan, &BoxOptions::default())
}

pub fn to_room_boxes_with(plan: &FloorPlan, o: &BoxOptions) -> Vec<RoomBox> {
    let mut p = plan.clone();
    let rot = if o.align { align_plan(&mut p) } else { 0.0 };
    let mut out = Vec::new();
    for l in &p.levels {
        let level_h = geom::median(&l.walls.iter().filter_map(|w| w.height_ft.map(|h| h as f64)).collect::<Vec<_>>());
        for r in &l.rooms {
            let poly: Vec<P> = r.polygon_ft.iter().map(|q| p64(*q)).collect();
            if poly.len() < 3 {
                continue;
            }
            let (rect, diff) = best_rect(&poly);
            let (x0, y0, x1, y1) = (rect[0], rect[1], rect[2], rect[3]);
            let (w, d) = (x1 - x0, y1 - y0);
            let h = r.height_ft.map(|h| h as f64).or(level_h).unwrap_or(o.default_height_ft as f64);
            let mut doors = Vec::new();
            let mut windows = Vec::new();
            for op in &l.openings {
                let at = p64(op.at);
                let half_t = op.wall.and_then(|i| l.walls.get(i)).map(|w| w.thickness_ft as f64 * 0.5).unwrap_or(0.0);
                let tol = (o.edge_tolerance_ft as f64 + half_t).min(2.0);
                let n = poly.len();
                let dpoly = (0..n).map(|i| geom::seg_dist(at, poly[i], poly[(i + 1) % n]).0).fold(f64::MAX, f64::min);
                if dpoly > tol {
                    continue;
                }
                // Nearest box side.
                let sides = [
                    ("back", (at[1] - y0).abs(), at[0] - x0, w),
                    ("front", (at[1] - y1).abs(), at[0] - x0, w),
                    ("left", (at[0] - x0).abs(), at[1] - y0, d),
                    ("right", (at[0] - x1).abs(), at[1] - y0, d),
                ];
                let Some(&(wall, _, along, len)) = sides.iter().min_by(|a, b| a.1.total_cmp(&b.1)) else { continue };
                let width = (op.width_ft as f64).min(len * 0.95);
                let along = along.clamp(width * 0.5, (len - width * 0.5).max(width * 0.5));
                let (dh, ds) = match op.kind {
                    OpeningKind::Door => (6.67, 0.0),
                    OpeningKind::Window => (4.0, 3.0),
                };
                let item = WallItem {
                    wall: wall.to_string(),
                    along: along as f32,
                    width: width as f32,
                    height: op.height_ft.unwrap_or(dh),
                    sill: op.sill_ft.unwrap_or(ds),
                };
                match op.kind {
                    OpeningKind::Door => doors.push(item),
                    OpeningKind::Window => windows.push(item),
                }
            }
            let furniture = l
                .furniture
                .iter()
                .filter(|f| geom::point_in_poly(p64(f.center_ft), &poly))
                .map(|f| BoxFurniture {
                    category: f.category.clone(),
                    at: [(f.center_ft[0] as f64 - x0) as f32, (f.center_ft[1] as f64 - y0) as f32],
                    size: f.size_ft,
                    yaw_deg: f.yaw_deg,
                })
                .collect();
            out.push(RoomBox {
                name: r.name.clone(),
                kind: r.kind.clone(),
                level: l.name.clone(),
                elevation_ft: l.elevation_ft,
                origin_ft: [x0 as f32, y0 as f32],
                w: w as f32,
                d: d as f32,
                h: h as f32,
                doors,
                windows,
                furniture,
                irregular: diff > 0.08,
                polygon_local: poly.iter().map(|q| [(q[0] - x0) as f32, (q[1] - y0) as f32]).collect(),
                plan_rotation_deg: rot,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l_shape_is_irregular() {
        let l = vec![[0.0, 0.0], [20.0, 0.0], [20.0, 6.0], [8.0, 6.0], [8.0, 14.0], [0.0, 14.0]];
        let (r, diff) = best_rect(&l);
        assert!(diff > 0.08);
        assert!(r[2] - r[0] > 7.0);
        let sq = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 8.0], [0.0, 8.0]];
        assert!(best_rect(&sq).1 < 1e-9);
    }
}
