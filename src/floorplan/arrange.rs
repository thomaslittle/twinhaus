//! Planar arrangement of wall segments: closing door gaps, finding the closed
//! regions (rooms) they bound, and pairing double-line walls into centrelines.
//!
//! Everything here works in feet.

use std::collections::{HashMap, HashSet};

use super::geom::*;

pub type Seg = (P, P);

/// Vertex snapping grid: points within `tol` of an existing vertex reuse it.
struct VGrid {
    cell: f64,
    map: HashMap<(i64, i64), Vec<usize>>,
    pts: Vec<P>,
}

impl VGrid {
    fn new(tol: f64) -> Self {
        VGrid { cell: tol.max(1e-6), map: HashMap::new(), pts: Vec::new() }
    }
    fn key(&self, p: P) -> (i64, i64) {
        ((p[0] / self.cell).floor() as i64, (p[1] / self.cell).floor() as i64)
    }
    fn find(&self, p: P, tol: f64) -> Option<usize> {
        let (kx, ky) = self.key(p);
        let mut best: Option<(usize, f64)> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(v) = self.map.get(&(kx + dx, ky + dy)) {
                    for &i in v {
                        let d = dist(self.pts[i], p);
                        if d <= tol && best.is_none_or(|b| d < b.1) {
                            best = Some((i, d));
                        }
                    }
                }
            }
        }
        best.map(|b| b.0)
    }
    fn get_or_insert(&mut self, p: P, tol: f64) -> usize {
        if let Some(i) = self.find(p, tol) {
            return i;
        }
        let i = self.pts.len();
        self.pts.push(p);
        let k = self.key(p);
        self.map.entry(k).or_default().push(i);
        i
    }
}

fn seg_bbox(a: P, b: P, pad: f64) -> [f64; 4] {
    [a[0].min(b[0]) - pad, a[1].min(b[1]) - pad, a[0].max(b[0]) + pad, a[1].max(b[1]) + pad]
}

fn boxes_overlap(a: &[f64; 4], b: &[f64; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

/// Options for [`find_faces`].
#[derive(Clone, Copy, Debug)]
pub struct FaceOpts {
    /// Snapping tolerance (ft). Endpoints closer than this are merged.
    pub tol: f64,
    /// Faces with less net area are ignored (sq ft).
    pub min_area: f64,
    /// Faces whose mean width `2 * area / perimeter` is below this are wall bodies, not rooms.
    pub min_width: f64,
}

impl Default for FaceOpts {
    fn default() -> Self {
        FaceOpts { tol: 0.22, min_area: 15.0, min_width: 1.0 }
    }
}

/// A closed region bounded by segments.
#[derive(Clone, Debug)]
pub struct Face {
    /// Outer boundary, counter-clockwise in math orientation (positive shoelace area).
    pub poly: Vec<P>,
    /// Area minus any holes (islands of other geometry inside it).
    pub net_area: f64,
}

/// Finds the bounded faces of the planar arrangement formed by `segs`.
/// Handles duplicates, overlaps, crossings and T-junctions; the outer
/// (unbounded) face is never returned.
pub fn find_faces(segs: &[Seg], o: &FaceOpts) -> Vec<Face> {
    let tol = o.tol;
    let mut grid = VGrid::new(tol);
    let mut es: Vec<(usize, usize)> = Vec::new();
    for &(a, b) in segs {
        if !(a[0].is_finite() && a[1].is_finite() && b[0].is_finite() && b[1].is_finite()) {
            continue;
        }
        let va = grid.get_or_insert(a, tol);
        let vb = grid.get_or_insert(b, tol);
        if va != vb {
            es.push((va, vb));
        }
    }
    if es.is_empty() {
        return Vec::new();
    }
    let n0 = grid.pts.len();
    let mut splits: Vec<Vec<(f64, usize)>> = es.iter().map(|&(a, b)| vec![(0.0, a), (1.0, b)]).collect();

    // Vertex lying on another segment's interior: split there (T-junctions, overlaps).
    let mut order: Vec<usize> = (0..n0).collect();
    order.sort_by(|&i, &j| grid.pts[i][0].total_cmp(&grid.pts[j][0]));
    let xs: Vec<f64> = order.iter().map(|&i| grid.pts[i][0]).collect();
    for (si, &(va, vb)) in es.iter().enumerate() {
        let (pa, pb) = (grid.pts[va], grid.pts[vb]);
        let bb = seg_bbox(pa, pb, tol);
        let start = xs.partition_point(|&x| x < bb[0]);
        for k in start..order.len() {
            if xs[k] > bb[2] {
                break;
            }
            let v = order[k];
            if v == va || v == vb {
                continue;
            }
            let p = grid.pts[v];
            if p[1] < bb[1] || p[1] > bb[3] {
                continue;
            }
            let (d, t) = seg_dist(p, pa, pb);
            if d <= tol && t > 1e-9 && t < 1.0 - 1e-9 {
                splits[si].push((t, v));
            }
        }
    }

    // Proper crossings.
    let mut idx: Vec<usize> = (0..es.len()).collect();
    let bbs: Vec<[f64; 4]> = es.iter().map(|&(a, b)| seg_bbox(grid.pts[a], grid.pts[b], tol * 0.5)).collect();
    idx.sort_by(|&i, &j| bbs[i][0].total_cmp(&bbs[j][0]));
    for ii in 0..idx.len() {
        let i = idx[ii];
        for &j in &idx[ii + 1..] {
            if bbs[j][0] > bbs[i][2] {
                break;
            }
            if !boxes_overlap(&bbs[i], &bbs[j]) {
                continue;
            }
            let (a, b) = es[i];
            let (c, d) = es[j];
            if a == c || a == d || b == c || b == d {
                continue;
            }
            let (pa, pb, qa, qb) = (grid.pts[a], grid.pts[b], grid.pts[c], grid.pts[d]);
            let r = sub(pb, pa);
            let s = sub(qb, qa);
            let den = cross(r, s);
            if den.abs() < 1e-9 * len(r) * len(s) {
                continue;
            }
            let qp = sub(qa, pa);
            let t = cross(qp, s) / den;
            let u = cross(qp, r) / den;
            let et = 1e-9;
            if t > et && t < 1.0 - et && u > et && u < 1.0 - et {
                let x = add(pa, mul(r, t));
                let v = grid.get_or_insert(x, tol);
                splits[i].push((t, v));
                splits[j].push((u, v));
            }
        }
    }

    // Unique edges.
    let mut edges: HashSet<(usize, usize)> = HashSet::new();
    for sp in &mut splits {
        sp.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut prev = sp[0].1;
        for &(_, v) in sp.iter().skip(1) {
            if v != prev {
                edges.insert((prev.min(v), prev.max(v)));
                prev = v;
            }
        }
    }
    let nv = grid.pts.len();
    let pts = grid.pts;
    let mut adj: Vec<HashSet<usize>> = vec![HashSet::new(); nv];
    for &(a, b) in &edges {
        adj[a].insert(b);
        adj[b].insert(a);
    }
    // Prune dangling edges.
    let mut stack: Vec<usize> = (0..nv).filter(|&v| adj[v].len() == 1).collect();
    while let Some(v) = stack.pop() {
        if adj[v].len() != 1 {
            continue;
        }
        let w = *adj[v].iter().next().unwrap();
        adj[v].clear();
        adj[w].remove(&v);
        if adj[w].len() == 1 {
            stack.push(w);
        }
    }
    // Sorted neighbour lists.
    let nb: Vec<Vec<usize>> = (0..nv)
        .map(|v| {
            let mut l: Vec<usize> = adj[v].iter().copied().collect();
            l.sort_by(|&x, &y| {
                let ax = (pts[x][1] - pts[v][1]).atan2(pts[x][0] - pts[v][0]);
                let ay = (pts[y][1] - pts[v][1]).atan2(pts[y][0] - pts[v][0]);
                ax.total_cmp(&ay)
            });
            l
        })
        .collect();
    let mut pos: HashMap<(usize, usize), usize> = HashMap::new();
    for (v, l) in nb.iter().enumerate() {
        for (k, &w) in l.iter().enumerate() {
            pos.insert((v, w), k);
        }
    }
    // Components (for hole assignment).
    let mut comp: Vec<usize> = (0..nv).collect();
    fn root(c: &mut [usize], mut x: usize) -> usize {
        while c[x] != x {
            c[x] = c[c[x]];
            x = c[x];
        }
        x
    }
    for (v, l) in nb.iter().enumerate() {
        for &w in l {
            let (a, b) = (root(&mut comp, v), root(&mut comp, w));
            if a != b {
                comp[a] = b;
            }
        }
    }
    // Trace faces: from half-edge (a -> b), continue with the neighbour of b just
    // clockwise of a. Bounded faces come out with positive signed area.
    let total_half = edges.len() * 2 + 4;
    let mut visited: HashSet<(usize, usize)> = HashSet::new();
    let mut cycles: Vec<Vec<usize>> = Vec::new();
    for v in 0..nv {
        for &w in &nb[v] {
            if visited.contains(&(v, w)) {
                continue;
            }
            let mut cyc = Vec::new();
            let (mut a, mut b) = (v, w);
            let mut steps = 0;
            loop {
                visited.insert((a, b));
                cyc.push(a);
                let l = &nb[b];
                let p = pos[&(b, a)];
                let nxt = l[(p + l.len() - 1) % l.len()];
                a = b;
                b = nxt;
                steps += 1;
                if (a, b) == (v, w) || steps > total_half || visited.contains(&(a, b)) {
                    break;
                }
            }
            if cyc.len() >= 3 {
                cycles.push(cyc);
            }
        }
    }
    let polys: Vec<Vec<P>> = cycles.iter().map(|c| c.iter().map(|&i| pts[i]).collect()).collect();
    let areas: Vec<f64> = polys.iter().map(|p| area_signed(p)).collect();
    let comps: Vec<usize> = cycles.iter().map(|c| root(&mut comp, c[0])).collect();
    let mut hole_area = vec![0.0; polys.len()];
    let mut hole_perim = vec![0.0; polys.len()];
    for h in 0..polys.len() {
        if areas[h] >= 0.0 {
            continue;
        }
        let test = polys[h][0];
        let mut best: Option<usize> = None;
        for f in 0..polys.len() {
            if areas[f] <= 0.0 || comps[f] == comps[h] || areas[f] <= -areas[h] {
                continue;
            }
            if point_in_poly(test, &polys[f]) && best.is_none_or(|b| areas[f] < areas[b]) {
                best = Some(f);
            }
        }
        if let Some(f) = best {
            hole_area[f] += -areas[h];
            hole_perim[f] += perimeter(&polys[h]);
        }
    }
    let mut out = Vec::new();
    for f in 0..polys.len() {
        if areas[f] <= 0.0 {
            continue;
        }
        let net = areas[f] - hole_area[f];
        let per = perimeter(&polys[f]) + hole_perim[f];
        if net < o.min_area || per <= 0.0 || 2.0 * net / per < o.min_width {
            continue;
        }
        let poly = simplify(&polys[f], 0.02);
        if poly.len() >= 3 {
            out.push(Face { poly, net_area: net });
        }
    }
    out
}

/// An open end of a segment that connects to nothing.
struct Dangle {
    seg: usize,
    p: P,
    /// Outward direction (away from the segment body).
    d: P,
}

fn dangling_ends(segs: &[Seg], tol: f64) -> Vec<Dangle> {
    let mut grid = VGrid::new(tol);
    let mut count: HashMap<usize, usize> = HashMap::new();
    let mut ids = Vec::with_capacity(segs.len() * 2);
    for &(a, b) in segs {
        for p in [a, b] {
            let v = grid.get_or_insert(p, tol);
            *count.entry(v).or_default() += 1;
            ids.push(v);
        }
    }
    let bbs: Vec<[f64; 4]> = segs.iter().map(|&(a, b)| seg_bbox(a, b, tol)).collect();
    let mut out = Vec::new();
    for (si, &(a, b)) in segs.iter().enumerate() {
        if dist(a, b) < tol {
            continue;
        }
        for (end, p, q) in [(0, a, b), (1, b, a)] {
            if count[&ids[si * 2 + end]] > 1 {
                continue;
            }
            // T-junction onto another segment counts as connected.
            let on_other = segs.iter().enumerate().any(|(sj, &(c, d))| {
                sj != si
                    && p[0] >= bbs[sj][0]
                    && p[0] <= bbs[sj][2]
                    && p[1] >= bbs[sj][1]
                    && p[1] <= bbs[sj][3]
                    && seg_dist(p, c, d).0 <= tol
            });
            if !on_other {
                out.push(Dangle { seg: si, p, d: norm(sub(p, q)) });
            }
        }
    }
    out
}

/// Result of [`close_gaps`].
#[derive(Debug, Default)]
pub struct GapFix {
    /// Segments added to close the plan.
    pub added: Vec<Seg>,
    /// The subset of `added` that bridged a straight gap in a wall (likely doorways).
    pub doorways: Vec<Seg>,
}

/// Closes gaps that keep rooms from being closed:
/// * straight gaps between two collinear wall ends up to `max_gap` (doorways),
/// * short overshoot-free corners/T-junctions by extending an open end up to `max_ext`.
pub fn close_gaps(segs: &[Seg], tol: f64, max_gap: f64, max_ext: f64) -> GapFix {
    let mut fix = GapFix::default();
    let dang = dangling_ends(segs, tol);
    let cos3 = 3f64.to_radians().cos();
    // Collinear pairs.
    let best_partner = |i: usize| -> Option<usize> {
        let a = &dang[i];
        let mut best: Option<(usize, f64)> = None;
        for (j, b) in dang.iter().enumerate() {
            if j == i || b.seg == a.seg {
                continue;
            }
            let g = sub(b.p, a.p);
            let gl = len(g);
            if gl <= tol || gl > max_gap {
                continue;
            }
            if dot(g, a.d) / gl < cos3 || dot(a.d, b.d) > -cos3 {
                continue;
            }
            if cross(a.d, g).abs() > 0.12 {
                continue;
            }
            if best.is_none_or(|x| gl < x.1) {
                best = Some((j, gl));
            }
        }
        best.map(|b| b.0)
    };
    let partners: Vec<Option<usize>> = (0..dang.len()).map(best_partner).collect();
    let mut used = vec![false; dang.len()];
    for i in 0..dang.len() {
        if used[i] {
            continue;
        }
        if let Some(j) = partners[i] {
            if partners[j] == Some(i) && !used[j] {
                used[i] = true;
                used[j] = true;
                let s = (dang[i].p, dang[j].p);
                fix.added.push(s);
                fix.doorways.push(s);
            }
        }
    }
    // Extensions for the rest.
    let dangling_by_seg: HashMap<(usize, bool), usize> =
        dang.iter().enumerate().map(|(k, d)| ((d.seg, dist(d.p, segs[d.seg].1) < dist(d.p, segs[d.seg].0)), k)).collect();
    for i in 0..dang.len() {
        if used[i] {
            continue;
        }
        let a = &dang[i];
        let ray_end = add(a.p, mul(a.d, max_ext));
        let mut best: Option<(f64, P, Option<usize>)> = None;
        for (sj, &(c, d)) in segs.iter().enumerate() {
            if sj == a.seg {
                continue;
            }
            // Extend the other segment at its dangling ends.
            let mut c2 = c;
            let mut d2 = d;
            let u = norm(sub(d, c));
            let ka = dangling_by_seg.get(&(sj, false)).copied().filter(|&k| !used[k]);
            let kb = dangling_by_seg.get(&(sj, true)).copied().filter(|&k| !used[k]);
            if ka.is_some() {
                c2 = sub(c, mul(u, max_ext));
            }
            if kb.is_some() {
                d2 = add(d, mul(u, max_ext));
            }
            let r = sub(ray_end, a.p);
            let s = sub(d2, c2);
            let den = cross(r, s);
            if den.abs() < 1e-9 * len(r) * len(s).max(1e-9) {
                continue;
            }
            let qp = sub(c2, a.p);
            let t = cross(qp, s) / den;
            let w = cross(qp, r) / den;
            if !(t > 1e-6 && t <= 1.0 && (-1e-9..=1.0 + 1e-9).contains(&w)) {
                continue;
            }
            let x = add(a.p, mul(r, t));
            let along = dot(sub(x, c), u);
            let seg_len = dist(c, d);
            let ext_end = if along < 0.0 {
                ka
            } else if along > seg_len {
                kb
            } else {
                None
            };
            if best.as_ref().is_none_or(|b| t < b.0) {
                best = Some((t, x, ext_end));
            }
        }
        if let Some((_, x, other)) = best {
            used[i] = true;
            if dist(a.p, x) > 1e-6 {
                fix.added.push((a.p, x));
            }
            if let Some(k) = other {
                used[k] = true;
                if dist(dang[k].p, x) > 1e-6 {
                    fix.added.push((dang[k].p, x));
                }
            }
        }
    }
    fix
}

/// Segments closing the gap a door/window symbol sits in: for every wall face
/// line that stops at the opening's jambs, adds a segment across the gap.
/// `c` is a point on the wall at the opening centre, `u` the wall direction.
pub fn bridge_opening(segs: &[Seg], c: P, u: P, width: f64) -> Vec<Seg> {
    let u = norm(u);
    let n = perp(u);
    let hw = width * 0.5;
    let sin10 = 10f64.to_radians().sin();
    // (offset, along) of jamb-side endpoints of face lines parallel to u.
    let mut cands: Vec<(f64, f64)> = Vec::new();
    for &(a, b) in segs {
        let du = norm(sub(b, a));
        if cross(du, u).abs() > sin10 || dist(a, b) < 0.05 {
            continue;
        }
        for (p, q) in [(a, b), (b, a)] {
            let off = dot(sub(p, c), n);
            let al = dot(sub(p, c), u);
            let alq = dot(sub(q, c), u);
            if off.abs() > 1.25 || (al.abs() - hw).abs() > 0.9 {
                continue;
            }
            // The segment must run away from the gap.
            if al.signum() != alq.signum() || alq.abs() <= al.abs() {
                continue;
            }
            cands.push((off, al));
        }
    }
    cands.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = Vec::new();
    let mut i = 0;
    while i < cands.len() {
        let mut j = i;
        while j + 1 < cands.len() && cands[j + 1].0 - cands[i].0 < 0.12 {
            j += 1;
        }
        let group = &cands[i..=j];
        let left = group.iter().filter(|g| g.1 < 0.0).max_by(|a, b| a.1.total_cmp(&b.1));
        let right = group.iter().filter(|g| g.1 > 0.0).min_by(|a, b| a.1.total_cmp(&b.1));
        if let (Some(l), Some(r)) = (left, right) {
            if r.1 - l.1 < width + 1.8 {
                let pl = add(c, add(mul(u, l.1), mul(n, l.0)));
                let pr = add(c, add(mul(u, r.1), mul(n, r.0)));
                out.push((pl, pr));
            }
        }
        i = j + 1;
    }
    out
}

/// A centreline wall produced by [`pair_walls`].
#[derive(Clone, Debug, PartialEq)]
pub struct CenterWall {
    pub a: P,
    pub b: P,
    /// 0 when the wall was a single line.
    pub thickness: f64,
}

/// Turns wall face lines into centreline walls. Parallel lines `min_t..max_t`
/// apart with overlapping extents become one wall of that thickness; leftover
/// stretches longer than `min_single` become single-line walls (thickness 0).
pub fn pair_walls(segs: &[Seg], min_t: f64, max_t: f64, min_single: f64) -> Vec<CenterWall> {
    let sin2 = 2f64.to_radians().sin();
    let mut out: Vec<CenterWall> = Vec::new();
    for (i, &(a, b)) in segs.iter().enumerate() {
        let li = dist(a, b);
        if li < 0.2 {
            continue;
        }
        let u = norm(sub(b, a));
        let n = perp(u);
        // (offset signed, s0, s1)
        let mut cands: Vec<(f64, f64, f64)> = Vec::new();
        for (j, &(c, d)) in segs.iter().enumerate() {
            if j == i {
                continue;
            }
            let lj = dist(c, d);
            if lj < 0.2 || cross(u, norm(sub(d, c))).abs() > sin2 {
                continue;
            }
            let oc = dot(sub(c, a), n);
            let od = dot(sub(d, a), n);
            if (oc - od).abs() > 0.05 {
                continue;
            }
            let off = (oc + od) * 0.5;
            if off.abs() < min_t || off.abs() > max_t {
                continue;
            }
            let (mut s0, mut s1) = (dot(sub(c, a), u), dot(sub(d, a), u));
            if s0 > s1 {
                std::mem::swap(&mut s0, &mut s1);
            }
            let (o0, o1) = (s0.max(0.0), s1.min(li));
            if o1 - o0 > 0.3 {
                cands.push((off, o0, o1));
            }
        }
        let mut covered: Vec<(f64, f64)> = Vec::new();
        if let Some(near) = cands.iter().map(|c| c.0.abs()).min_by(|x, y| x.total_cmp(y)) {
            let side = cands.iter().find(|c| c.0.abs() == near).map(|c| c.0.signum()).unwrap_or(1.0);
            for &(off, s0, s1) in &cands {
                if off.signum() != side {
                    continue;
                }
                covered.push((s0, s1));
                if (off.abs() - near).abs() < 0.06 {
                    let half = mul(n, off * 0.5);
                    out.push(CenterWall { a: add(add(a, mul(u, s0)), half), b: add(add(a, mul(u, s1)), half), thickness: off.abs() });
                }
            }
        }
        // Leftover uncovered stretches.
        covered.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut cur = 0.0;
        let mut gaps: Vec<(f64, f64)> = Vec::new();
        for &(s0, s1) in &covered {
            if s0 > cur {
                gaps.push((cur, s0));
            }
            cur = cur.max(s1);
        }
        if cur < li {
            gaps.push((cur, li));
        }
        for (s0, s1) in gaps {
            if s1 - s0 >= min_single {
                out.push(CenterWall { a: add(a, mul(u, s0)), b: add(a, mul(u, s1)), thickness: 0.0 });
            }
        }
    }
    merge_walls(out)
}

/// Merges collinear, overlapping walls of similar thickness.
/// Sorts by direction, then offset, then position, so it is O(n log n).
pub fn merge_walls(ws: Vec<CenterWall>) -> Vec<CenterWall> {
    struct It {
        ang: f64,
        a: P,
        b: P,
        t: f64,
    }
    let mut items: Vec<It> = ws
        .into_iter()
        .filter(|w| dist(w.a, w.b) > 1e-9)
        .map(|w| {
            let d = sub(w.b, w.a);
            // Canonical angle in [-45, 135) degrees so horizontal and vertical never wrap.
            let mut ang = d[1].atan2(d[0]).to_degrees().rem_euclid(180.0);
            if ang >= 135.0 {
                ang -= 180.0;
            }
            let u = [ang.to_radians().cos(), ang.to_radians().sin()];
            let (a, b) = if dot(d, u) >= 0.0 { (w.a, w.b) } else { (w.b, w.a) };
            It { ang, a, b, t: w.thickness }
        })
        .collect();
    items.sort_by(|x, y| x.ang.total_cmp(&y.ang));
    let mut out = Vec::new();
    let mut i = 0;
    while i < items.len() {
        let mut j = i;
        while j + 1 < items.len() && items[j + 1].ang - items[j].ang < 1.0 {
            j += 1;
        }
        // One direction cluster.
        let ang = items[i..=j].iter().map(|x| x.ang).sum::<f64>() / (j - i + 1) as f64;
        let u = [ang.to_radians().cos(), ang.to_radians().sin()];
        let n = perp(u);
        let mut lin: Vec<(f64, f64, f64, f64)> = items[i..=j]
            .iter()
            .map(|x| {
                let off = (dot(x.a, n) + dot(x.b, n)) * 0.5;
                (off, dot(x.a, u), dot(x.b, u), x.t)
            })
            .collect();
        lin.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut k = 0;
        while k < lin.len() {
            let mut m = k;
            while m + 1 < lin.len() && lin[m + 1].0 - lin[m].0 < 0.08 {
                m += 1;
            }
            let off = lin[k..=m].iter().map(|x| x.0).sum::<f64>() / (m - k + 1) as f64;
            let mut run: Vec<(f64, f64, f64)> = lin[k..=m].iter().map(|x| (x.1.min(x.2), x.1.max(x.2), x.3)).collect();
            run.sort_by(|x, y| x.0.total_cmp(&y.0));
            // Sweep; walls of clearly different thickness stay separate.
            let mut open: Vec<(f64, f64, f64)> = Vec::new();
            for seg in run {
                match open.iter_mut().find(|o| seg.0 <= o.1 + 0.05 && (o.2 - seg.2).abs() <= 0.1) {
                    Some(o) => {
                        o.1 = o.1.max(seg.1);
                        o.2 = o.2.max(seg.2);
                    }
                    None => open.push(seg),
                }
            }
            for (s0, s1, t) in open {
                let base = mul(n, off);
                out.push(CenterWall { a: add(base, mul(u, s0)), b: add(base, mul(u, s1)), thickness: t });
            }
            k = m + 1;
        }
        i = j + 1;
    }
    out
}

/// Distances from each segment to its nearest parallel, overlapping neighbour,
/// in the segments' own units (used to infer units from typical wall thickness).
pub fn nearest_parallel_distances(segs: &[Seg], max_count: usize) -> Vec<f64> {
    let sin2 = 2f64.to_radians().sin();
    let step = (segs.len() / max_count.max(1)).max(1);
    let mut out = Vec::new();
    for i in (0..segs.len()).step_by(step) {
        let (a, b) = segs[i];
        let li = dist(a, b);
        if li <= 0.0 {
            continue;
        }
        let u = norm(sub(b, a));
        let n = perp(u);
        let mut best = f64::MAX;
        for (j, &(c, d)) in segs.iter().enumerate() {
            if j == i || cross(u, norm(sub(d, c))).abs() > sin2 {
                continue;
            }
            let off = (dot(sub(c, a), n) + dot(sub(d, a), n)) * 0.5;
            if off.abs() < li * 1e-4 {
                continue;
            }
            let (mut s0, mut s1) = (dot(sub(c, a), u), dot(sub(d, a), u));
            if s0 > s1 {
                std::mem::swap(&mut s0, &mut s1);
            }
            if s1.min(li) - s0.max(0.0) > 0.25 * li.min(s1 - s0) {
                best = best.min(off.abs());
            }
        }
        if best < f64::MAX {
            out.push(best);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Seg> {
        vec![([x0, y0], [x1, y0]), ([x1, y0], [x1, y1]), ([x1, y1], [x0, y1]), ([x0, y1], [x0, y0])]
    }

    #[test]
    fn two_rooms_single_line() {
        let mut s = rect(0.0, 0.0, 20.0, 10.0);
        s.push(([12.0, 0.0], [12.0, 10.0]));
        let f = find_faces(&s, &FaceOpts::default());
        assert_eq!(f.len(), 2);
        let mut a: Vec<f64> = f.iter().map(|f| f.net_area).collect();
        a.sort_by(|x, y| x.total_cmp(y));
        assert!((a[0] - 80.0).abs() < 1e-6 && (a[1] - 120.0).abs() < 1e-6);
    }

    #[test]
    fn double_line_ring_is_not_a_room() {
        let mut s = rect(0.0, 0.0, 20.0, 10.0);
        s.extend(rect(0.5, 0.5, 19.5, 9.5));
        let f = find_faces(&s, &FaceOpts::default());
        assert_eq!(f.len(), 1, "{f:?}");
        assert!((f[0].net_area - 19.0 * 9.0).abs() < 1e-6);
    }

    #[test]
    fn gaps_are_closed() {
        // Doorway gap on the bottom wall, and a 2" corner miss.
        let s = vec![
            ([0.0, 0.0], [4.0, 0.0]),
            ([7.0, 0.0], [12.0, 0.0]),
            ([12.0, 0.0], [12.0, 9.9]),
            ([12.0, 10.0], [0.15, 10.0]),
            ([0.0, 10.0], [0.0, 0.0]),
        ];
        let fix = close_gaps(&s, 0.05, 4.5, 0.75);
        assert_eq!(fix.doorways.len(), 1);
        let mut all = s.clone();
        all.extend(fix.added);
        let f = find_faces(&all, &FaceOpts { tol: 0.05, ..Default::default() });
        assert_eq!(f.len(), 1);
    }

    #[test]
    fn pairs_double_lines() {
        let s = vec![([0.0, 0.0], [10.0, 0.0]), ([0.0, 0.5], [10.0, 0.5])];
        let w = pair_walls(&s, 0.15, 1.6, 1.5);
        assert_eq!(w.len(), 1);
        assert!((w[0].thickness - 0.5).abs() < 1e-9);
        assert!((w[0].a[1] - 0.25).abs() < 1e-9);
    }
}
