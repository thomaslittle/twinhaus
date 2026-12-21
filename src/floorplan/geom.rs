//! Small 2D geometry helpers (f64) shared by the importers.

pub type P = [f64; 2];

#[inline]
pub fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}
#[inline]
pub fn add(a: P, b: P) -> P {
    [a[0] + b[0], a[1] + b[1]]
}
#[inline]
pub fn mul(a: P, s: f64) -> P {
    [a[0] * s, a[1] * s]
}
#[inline]
pub fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}
#[inline]
pub fn cross(a: P, b: P) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
#[inline]
pub fn len(a: P) -> f64 {
    (a[0] * a[0] + a[1] * a[1]).sqrt()
}
#[inline]
pub fn dist(a: P, b: P) -> f64 {
    len(sub(a, b))
}
#[inline]
pub fn mid(a: P, b: P) -> P {
    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]
}
#[inline]
pub fn norm(a: P) -> P {
    let l = len(a);
    if l < 1e-12 {
        [1.0, 0.0]
    } else {
        [a[0] / l, a[1] / l]
    }
}
#[inline]
pub fn perp(a: P) -> P {
    [-a[1], a[0]]
}
#[inline]
pub fn rotate(p: P, ang: f64) -> P {
    let (s, c) = ang.sin_cos();
    [p[0] * c - p[1] * s, p[0] * s + p[1] * c]
}

/// Signed shoelace area.
pub fn area_signed(poly: &[P]) -> f64 {
    let n = poly.len();
    if n < 3 {
        return 0.0;
    }
    let mut s = 0.0;
    for i in 0..n {
        s += cross(poly[i], poly[(i + 1) % n]);
    }
    s * 0.5
}

pub fn area(poly: &[P]) -> f64 {
    area_signed(poly).abs()
}

pub fn perimeter(poly: &[P]) -> f64 {
    let n = poly.len();
    (0..n).map(|i| dist(poly[i], poly[(i + 1) % n])).sum()
}

/// Even-odd point-in-polygon.
pub fn point_in_poly(pt: P, poly: &[P]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (poly[i], poly[j]);
        if (a[1] > pt[1]) != (b[1] > pt[1]) {
            let x = a[0] + (pt[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
            if pt[0] < x {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// `[min_x, min_y, max_x, max_y]`.
pub fn bbox<'a>(pts: impl IntoIterator<Item = &'a P>) -> Option<[f64; 4]> {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    let mut any = false;
    for p in pts {
        if !p[0].is_finite() || !p[1].is_finite() {
            continue;
        }
        any = true;
        b[0] = b[0].min(p[0]);
        b[1] = b[1].min(p[1]);
        b[2] = b[2].max(p[0]);
        b[3] = b[3].max(p[1]);
    }
    any.then_some(b)
}

/// Distance from `p` to segment `ab` and the clamped parameter along it.
pub fn seg_dist(p: P, a: P, b: P) -> (f64, f64) {
    let ab = sub(b, a);
    let l2 = dot(ab, ab);
    if l2 < 1e-18 {
        return (dist(p, a), 0.0);
    }
    let t = (dot(sub(p, a), ab) / l2).clamp(0.0, 1.0);
    (dist(p, add(a, mul(ab, t))), t)
}

/// Dominant wall direction modulo 90 degrees, in radians within (-pi/4, pi/4].
/// Each item is a direction vector; its length is its weight.
pub fn dominant_angle(dirs: impl IntoIterator<Item = P>) -> Option<f64> {
    // Histogram with 0.5 degree bins over [0, 90), then refine with a local mean.
    const BINS: usize = 180;
    let mut h = [0.0f64; BINS];
    let mut total = 0.0;
    let mut items = Vec::new();
    for d in dirs {
        let w = len(d);
        if w < 1e-9 {
            continue;
        }
        let mut a = d[1].atan2(d[0]).to_degrees().rem_euclid(90.0);
        if a >= 90.0 {
            a -= 90.0;
        }
        h[((a / 0.5) as usize).min(BINS - 1)] += w;
        total += w;
        items.push((a, w));
    }
    if total <= 0.0 {
        return None;
    }
    // Smooth with a +/-2 degree window (circular).
    let mut best = (0usize, -1.0);
    for i in 0..BINS {
        let mut s = 0.0;
        for k in -4i32..=4 {
            s += h[((i as i32 + k).rem_euclid(BINS as i32)) as usize];
        }
        if s > best.1 {
            best = (i, s);
        }
    }
    let peak = best.0 as f64 * 0.5 + 0.25;
    // Circular weighted mean of items within 3 degrees of the peak.
    let (mut sx, mut sy) = (0.0, 0.0);
    for (a, w) in items {
        let mut d = a - peak;
        if d > 45.0 {
            d -= 90.0;
        }
        if d < -45.0 {
            d += 90.0;
        }
        if d.abs() <= 3.0 {
            let r = (a * 4.0).to_radians();
            sx += w * r.cos();
            sy += w * r.sin();
        }
    }
    let mut ang = sy.atan2(sx).to_degrees() / 4.0; // in (-45, 45]
    if ang <= -45.0 {
        ang += 90.0;
    }
    Some(ang.to_radians())
}

/// Sutherland-Hodgman clip of any simple polygon against an axis-aligned rect.
/// Area of the result is exact even for concave input.
pub fn clip_rect(poly: &[P], r: [f64; 4]) -> Vec<P> {
    let mut out: Vec<P> = poly.to_vec();
    for edge in 0..4 {
        if out.is_empty() {
            break;
        }
        let inp = std::mem::take(&mut out);
        let inside = |p: P| match edge {
            0 => p[0] >= r[0],
            1 => p[0] <= r[2],
            2 => p[1] >= r[1],
            _ => p[1] <= r[3],
        };
        let inter = |a: P, b: P| -> P {
            let t = match edge {
                0 => (r[0] - a[0]) / (b[0] - a[0]),
                1 => (r[2] - a[0]) / (b[0] - a[0]),
                2 => (r[1] - a[1]) / (b[1] - a[1]),
                _ => (r[3] - a[1]) / (b[1] - a[1]),
            };
            add(a, mul(sub(b, a), t))
        };
        let n = inp.len();
        for i in 0..n {
            let cur = inp[i];
            let prev = inp[(i + n - 1) % n];
            let (ci, pi) = (inside(cur), inside(prev));
            if ci {
                if !pi {
                    out.push(inter(prev, cur));
                }
                out.push(cur);
            } else if pi {
                out.push(inter(prev, cur));
            }
        }
    }
    out
}

/// Drops repeated and collinear vertices.
pub fn simplify(poly: &[P], tol: f64) -> Vec<P> {
    let mut v: Vec<P> = Vec::with_capacity(poly.len());
    for &p in poly {
        if v.last().is_none_or(|q| dist(*q, p) > tol * 0.01) {
            v.push(p);
        }
    }
    while v.len() > 1 && dist(v[0], *v.last().unwrap()) <= tol * 0.01 {
        v.pop();
    }
    let mut changed = true;
    while changed && v.len() > 3 {
        changed = false;
        let n = v.len();
        for i in 0..n {
            let a = v[(i + n - 1) % n];
            let b = v[i];
            let c = v[(i + 1) % n];
            let (d, _) = seg_dist(b, a, c);
            let collinear = d <= tol && dot(sub(b, a), sub(c, b)) >= 0.0;
            if collinear || dist(a, b) < tol * 0.01 {
                v.remove(i);
                changed = true;
                break;
            }
        }
    }
    v
}

/// Convex hull (Andrew's monotone chain), counter-clockwise in math orientation.
pub fn convex_hull(pts: &[P]) -> Vec<P> {
    let mut p: Vec<P> = pts.iter().copied().filter(|q| q[0].is_finite() && q[1].is_finite()).collect();
    p.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    p.dedup_by(|a, b| dist(*a, *b) < 1e-9);
    if p.len() < 3 {
        return p;
    }
    let mut lower: Vec<P> = Vec::new();
    for &q in &p {
        while lower.len() >= 2 && cross(sub(lower[lower.len() - 1], lower[lower.len() - 2]), sub(q, lower[lower.len() - 2])) <= 0.0 {
            lower.pop();
        }
        lower.push(q);
    }
    let mut upper: Vec<P> = Vec::new();
    for &q in p.iter().rev() {
        while upper.len() >= 2 && cross(sub(upper[upper.len() - 1], upper[upper.len() - 2]), sub(q, upper[upper.len() - 2])) <= 0.0 {
            upper.pop();
        }
        upper.push(q);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// 2D affine transform `[a, b, c, d, e, f]` mapping (x, y) to (a x + c y + e, b x + d y + f)
/// (the SVG matrix convention).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine(pub [f64; 6]);

impl Default for Affine {
    fn default() -> Self {
        Affine::IDENTITY
    }
}

impl Affine {
    pub const IDENTITY: Affine = Affine([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    pub fn translate(x: f64, y: f64) -> Affine {
        Affine([1.0, 0.0, 0.0, 1.0, x, y])
    }
    pub fn scale(sx: f64, sy: f64) -> Affine {
        Affine([sx, 0.0, 0.0, sy, 0.0, 0.0])
    }
    pub fn rotate(rad: f64) -> Affine {
        let (s, c) = rad.sin_cos();
        Affine([c, s, -s, c, 0.0, 0.0])
    }
    /// `self * o`: apply `o` first, then `self`.
    pub fn then_apply(&self, o: &Affine) -> Affine {
        let [a, b, c, d, e, f] = self.0;
        let [a2, b2, c2, d2, e2, f2] = o.0;
        Affine([a * a2 + c * b2, b * a2 + d * b2, a * c2 + c * d2, b * c2 + d * d2, a * e2 + c * f2 + e, b * e2 + d * f2 + f])
    }
    pub fn apply(&self, p: P) -> P {
        let [a, b, c, d, e, f] = self.0;
        [a * p[0] + c * p[1] + e, b * p[0] + d * p[1] + f]
    }
    /// Applies only the linear part (for directions).
    pub fn apply_vec(&self, p: P) -> P {
        let [a, b, c, d, _, _] = self.0;
        [a * p[0] + c * p[1], b * p[0] + d * p[1]]
    }
    /// Mean linear scale factor (sqrt of |det|).
    pub fn mean_scale(&self) -> f64 {
        let [a, b, c, d, _, _] = self.0;
        (a * d - b * c).abs().sqrt()
    }
}

/// Points along a circular arc from angle `a0` sweeping `sweep` radians.
pub fn arc_points(c: P, r: f64, a0: f64, sweep: f64) -> Vec<P> {
    let n = ((sweep.abs() / 10f64.to_radians()).ceil() as usize).clamp(2, 72);
    (0..=n)
        .map(|i| {
            let a = a0 + sweep * i as f64 / n as f64;
            [c[0] + r * a.cos(), c[1] + r * a.sin()]
        })
        .collect()
}

/// Median of a list (sorted copy); `None` when empty.
pub fn median(v: &[f64]) -> Option<f64> {
    let mut s: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if s.is_empty() {
        return None;
    }
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    Some(if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) * 0.5 })
}

/// Robust extent: spans of the 2nd..98th percentile of point coordinates.
pub fn robust_extent(pts: &[P]) -> Option<[f64; 2]> {
    if pts.is_empty() {
        return None;
    }
    let mut xs: Vec<f64> = pts.iter().map(|p| p[0]).filter(|v| v.is_finite()).collect();
    let mut ys: Vec<f64> = pts.iter().map(|p| p[1]).filter(|v| v.is_finite()).collect();
    if xs.is_empty() {
        return None;
    }
    xs.sort_by(|a, b| a.total_cmp(b));
    ys.sort_by(|a, b| a.total_cmp(b));
    let q = |v: &[f64], f: f64| v[((v.len() - 1) as f64 * f).round() as usize];
    let (lo, hi) = if pts.len() >= 50 { (0.02, 0.98) } else { (0.0, 1.0) };
    Some([q(&xs, hi) - q(&xs, lo), q(&ys, hi) - q(&ys, lo)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn area_and_pip() {
        let sq = vec![[0.0, 0.0], [4.0, 0.0], [4.0, 3.0], [0.0, 3.0]];
        assert!((area(&sq) - 12.0).abs() < 1e-9);
        assert!(point_in_poly([1.0, 1.0], &sq));
        assert!(!point_in_poly([5.0, 1.0], &sq));
    }

    #[test]
    fn dominant_angle_detects_rotation() {
        let a = 30f64.to_radians();
        let dirs = vec![rotate([10.0, 0.0], a), rotate([0.0, 7.0], a), rotate([3.0, 0.0], a)];
        let got = dominant_angle(dirs).unwrap().to_degrees();
        assert!((got - 30.0).abs() < 0.2, "{got}");
        let got = dominant_angle(vec![[1.0, 0.0], [0.0, 1.0]]).unwrap().to_degrees();
        assert!(got.abs() < 0.3, "{got}");
    }

    #[test]
    fn clip_concave() {
        // L shape area 3 (2x2 minus 1x1)
        let l = vec![[0.0, 0.0], [2.0, 0.0], [2.0, 1.0], [1.0, 1.0], [1.0, 2.0], [0.0, 2.0]];
        let c = clip_rect(&l, [0.0, 0.0, 2.0, 1.0]);
        assert!((area(&c) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn affine_compose() {
        let t = Affine::translate(10.0, 0.0).then_apply(&Affine::scale(2.0, 2.0));
        assert_eq!(t.apply([1.0, 1.0]), [12.0, 2.0]);
    }
}
