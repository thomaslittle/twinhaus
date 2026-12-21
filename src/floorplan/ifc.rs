//! Pragmatic IFC (STEP physical file, IFC2X3 / IFC4) reader.
//!
//! Supported: IfcBuildingStorey, IfcSpace, IfcWall / IfcWallStandardCase,
//! IfcDoor / IfcWindow (OverallWidth / OverallHeight, position from the
//! filled IfcOpeningElement when present), IfcLocalPlacement chains, and
//! footprints from IfcExtrudedAreaSolid (rectangle, arbitrary closed,
//! circle and derived profiles; IfcPolyline, IfcIndexedPolyCurve and
//! IfcCompositeCurve outlines), boolean clipping results, mapped items,
//! faceted B-reps and triangulated face sets. Length units from
//! IfcUnitAssignment (IfcSIUnit or IfcConversionBasedUnit).

use std::collections::HashMap;

use super::build::{self, BuildOpts, RawLevel, RawOpening, RawPlan, RawRoom, RawWall};
use super::geom::{self, P};
use super::model::{FloorPlan, OpeningKind};
use super::ImportError;

#[derive(Clone, Debug)]
enum V {
    Ref(u64),
    Str(String),
    Num(f64),
    Enum(String),
    List(Vec<V>),
    Typed(String, Vec<V>),
    Null,
}

impl V {
    fn r(&self) -> Option<u64> {
        match self {
            V::Ref(r) => Some(*r),
            _ => None,
        }
    }
    fn f(&self) -> Option<f64> {
        match self {
            V::Num(n) => Some(*n),
            V::Typed(_, a) => a.first()?.f(),
            _ => None,
        }
    }
    fn s(&self) -> Option<&str> {
        match self {
            V::Str(s) => Some(s),
            V::Typed(_, a) => a.first()?.s(),
            _ => None,
        }
    }
    fn e(&self) -> Option<&str> {
        match self {
            V::Enum(s) => Some(s),
            _ => None,
        }
    }
    fn list(&self) -> &[V] {
        match self {
            V::List(l) => l,
            _ => &[],
        }
    }
}

/// Footprint (world points), bottom z, height, rectangle-profile YDim.
type Shape3 = (Vec<[f64; 3]>, f64, Option<f64>, Option<f64>);

struct Ent {
    ty: String,
    args: Vec<V>,
}

fn decode_step_string(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw).into_owned();
    if !s.contains('\\') {
        return s;
    }
    let mut out = String::new();
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        let rest: String = b[i..b.len().min(i + 4)].iter().collect();
        if rest.starts_with("\\X2\\") {
            i += 4;
            let mut units: Vec<u16> = Vec::new();
            while i + 4 <= b.len() && !b[i..].starts_with(&['\\']) {
                let h: String = b[i..i + 4].iter().collect();
                match u16::from_str_radix(&h, 16) {
                    Ok(u) => units.push(u),
                    Err(_) => break,
                }
                i += 4;
            }
            out.push_str(&String::from_utf16_lossy(&units));
            // skip \X0\
            if b[i..].iter().take(4).collect::<String>() == "\\X0\\" {
                i += 4;
            }
        } else if rest.starts_with("\\X\\") && i + 5 <= b.len() {
            let h: String = b[i + 3..i + 5].iter().collect();
            if let Ok(v) = u8::from_str_radix(&h, 16) {
                out.push(v as char);
            }
            i += 5;
        } else if rest.starts_with("\\S\\") && i + 3 < b.len() {
            out.push(char::from_u32(b[i + 3] as u32 + 128).unwrap_or('?'));
            i += 4;
        } else if rest.starts_with("\\\\") {
            out.push('\\');
            i += 2;
        } else if rest.starts_with("\\P") && i + 3 < b.len() && b[i + 3] == '\\' {
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        loop {
            while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
            if self.b[self.i..].starts_with(b"/*") {
                match self.b[self.i + 2..].windows(2).position(|w| w == b"*/") {
                    Some(p) => self.i += p + 4,
                    None => self.i = self.b.len(),
                }
            } else {
                break;
            }
        }
    }
    fn value(&mut self, depth: usize) -> Option<V> {
        self.ws();
        let c = *self.b.get(self.i)?;
        if depth > 64 {
            return None;
        }
        match c {
            b'$' | b'*' => {
                self.i += 1;
                Some(V::Null)
            }
            b'#' => {
                self.i += 1;
                let st = self.i;
                while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
                    self.i += 1;
                }
                std::str::from_utf8(&self.b[st..self.i]).ok()?.parse().ok().map(V::Ref)
            }
            b'\'' => {
                self.i += 1;
                let mut buf = Vec::new();
                loop {
                    let ch = *self.b.get(self.i)?;
                    self.i += 1;
                    if ch == b'\'' {
                        if self.b.get(self.i) == Some(&b'\'') {
                            buf.push(b'\'');
                            self.i += 1;
                        } else {
                            break;
                        }
                    } else {
                        buf.push(ch);
                    }
                }
                Some(V::Str(decode_step_string(&buf)))
            }
            b'"' => {
                self.i += 1;
                while self.i < self.b.len() && self.b[self.i] != b'"' {
                    self.i += 1;
                }
                self.i += 1;
                Some(V::Null)
            }
            b'.' => {
                self.i += 1;
                let st = self.i;
                while self.i < self.b.len() && self.b[self.i] != b'.' {
                    self.i += 1;
                }
                let s = String::from_utf8_lossy(&self.b[st..self.i]).to_uppercase();
                self.i += 1;
                Some(V::Enum(s))
            }
            b'(' => {
                self.i += 1;
                Some(V::List(self.args(depth + 1)?))
            }
            b'-' | b'+' | b'0'..=b'9' => {
                let st = self.i;
                self.i += 1;
                while self.i < self.b.len()
                    && (self.b[self.i].is_ascii_digit() || matches!(self.b[self.i], b'.' | b'E' | b'e' | b'-' | b'+'))
                {
                    self.i += 1;
                }
                let s = std::str::from_utf8(&self.b[st..self.i]).ok()?;
                let s = if s.ends_with('.') { format!("{s}0") } else { s.replace(".E", ".0E").replace(".e", ".0e") };
                s.parse().ok().map(V::Num)
            }
            c if c.is_ascii_alphabetic() => {
                let st = self.i;
                while self.i < self.b.len() && (self.b[self.i].is_ascii_alphanumeric() || self.b[self.i] == b'_') {
                    self.i += 1;
                }
                let name = String::from_utf8_lossy(&self.b[st..self.i]).to_uppercase();
                self.ws();
                if self.b.get(self.i) == Some(&b'(') {
                    self.i += 1;
                    Some(V::Typed(name, self.args(depth + 1)?))
                } else {
                    Some(V::Enum(name))
                }
            }
            _ => None,
        }
    }
    /// After '(' : values separated by ',' until ')'.
    fn args(&mut self, depth: usize) -> Option<Vec<V>> {
        let mut out = Vec::new();
        self.ws();
        if self.b.get(self.i) == Some(&b')') {
            self.i += 1;
            return Some(out);
        }
        loop {
            out.push(self.value(depth)?);
            self.ws();
            match *self.b.get(self.i)? {
                b',' => self.i += 1,
                b')' => {
                    self.i += 1;
                    return Some(out);
                }
                _ => return None,
            }
        }
    }
    /// Skips to just after the next ';' outside strings.
    fn skip_stmt(&mut self) {
        let mut in_str = false;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            if c == b'\'' {
                in_str = !in_str;
            } else if c == b';' && !in_str {
                return;
            }
        }
    }
}

fn find_ci(h: &[u8], n: &[u8], from: usize) -> Option<usize> {
    h.get(from..)?.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n)).map(|p| p + from)
}

fn parse_step(bytes: &[u8]) -> Result<(HashMap<u64, Ent>, usize, String), String> {
    let schema = find_ci(bytes, b"FILE_SCHEMA", 0)
        .and_then(|i| {
            let s = &bytes[i..bytes.len().min(i + 200)];
            let q1 = s.iter().position(|&c| c == b'\'')?;
            let q2 = s[q1 + 1..].iter().position(|&c| c == b'\'')?;
            Some(String::from_utf8_lossy(&s[q1 + 1..q1 + 1 + q2]).into_owned())
        })
        .unwrap_or_default();
    let data = find_ci(bytes, b"DATA;", 0).ok_or("the file has no DATA section")?;
    let mut p = Parser { b: bytes, i: data + 5 };
    let mut ents = HashMap::new();
    let mut bad = 0;
    loop {
        p.ws();
        if p.i >= bytes.len() || bytes[p.i..].len() >= 7 && bytes[p.i..p.i + 7].eq_ignore_ascii_case(b"ENDSEC;") {
            break;
        }
        if bytes[p.i] != b'#' {
            bad += 1;
            p.skip_stmt();
            continue;
        }
        p.i += 1;
        let st = p.i;
        while p.i < bytes.len() && bytes[p.i].is_ascii_digit() {
            p.i += 1;
        }
        let id: Option<u64> = std::str::from_utf8(&bytes[st..p.i]).ok().and_then(|s| s.parse().ok());
        p.ws();
        if p.b.get(p.i) != Some(&b'=') || id.is_none() {
            bad += 1;
            p.skip_stmt();
            continue;
        }
        p.i += 1;
        let start = p.i;
        match p.value(0) {
            Some(V::Typed(ty, args)) => {
                ents.insert(id.unwrap(), Ent { ty, args });
                p.ws();
                if p.b.get(p.i) == Some(&b';') {
                    p.i += 1;
                } else {
                    p.skip_stmt();
                }
            }
            _ => {
                // Complex instance or damage: skip.
                p.i = start;
                p.skip_stmt();
                bad += 1;
            }
        }
    }
    Ok((ents, bad, schema))
}

/// Column-major 3D affine: x, y, z axes and origin.
#[derive(Clone, Copy, Debug)]
struct M3 {
    x: [f64; 3],
    y: [f64; 3],
    z: [f64; 3],
    o: [f64; 3],
}

const ID3: M3 = M3 { x: [1.0, 0.0, 0.0], y: [0.0, 1.0, 0.0], z: [0.0, 0.0, 1.0], o: [0.0, 0.0, 0.0] };

fn v3add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn v3mul(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn v3norm(a: [f64; 3]) -> [f64; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    if l < 1e-12 {
        a
    } else {
        v3mul(a, 1.0 / l)
    }
}
fn v3dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn v3cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

impl M3 {
    fn vec(&self, v: [f64; 3]) -> [f64; 3] {
        v3add(v3add(v3mul(self.x, v[0]), v3mul(self.y, v[1])), v3mul(self.z, v[2]))
    }
    fn pt(&self, v: [f64; 3]) -> [f64; 3] {
        v3add(self.o, self.vec(v))
    }
    fn then(&self, l: &M3) -> M3 {
        M3 { x: self.vec(l.x), y: self.vec(l.y), z: self.vec(l.z), o: self.pt(l.o) }
    }
}

struct Model {
    e: HashMap<u64, Ent>,
    place_memo: std::cell::RefCell<HashMap<u64, M3>>,
}

impl Model {
    fn get(&self, id: u64) -> Option<&Ent> {
        self.e.get(&id)
    }
    fn ty(&self, id: u64) -> &str {
        self.get(id).map(|e| e.ty.as_str()).unwrap_or("")
    }
    fn arg(&self, id: u64, i: usize) -> Option<&V> {
        self.get(id)?.args.get(i)
    }
    fn of_type(&self, tys: &[&str]) -> Vec<u64> {
        let mut v: Vec<u64> = self.e.iter().filter(|(_, e)| tys.contains(&e.ty.as_str())).map(|(k, _)| *k).collect();
        v.sort_unstable();
        v
    }
    fn coords(&self, id: u64) -> Option<[f64; 3]> {
        let e = self.get(id)?;
        if e.ty != "IFCCARTESIANPOINT" && e.ty != "IFCDIRECTION" {
            return None;
        }
        let l = e.args.first()?.list();
        let g = |i: usize| l.get(i).and_then(|v| v.f()).unwrap_or(0.0);
        Some([g(0), g(1), g(2)])
    }
    fn axis(&self, v: Option<&V>) -> M3 {
        let Some(id) = v.and_then(|v| v.r()) else { return ID3 };
        let Some(e) = self.get(id) else { return ID3 };
        let loc = e.args.first().and_then(|v| v.r()).and_then(|r| self.coords(r)).unwrap_or([0.0; 3]);
        let (z, xr) = match e.ty.as_str() {
            "IFCAXIS2PLACEMENT3D" => (
                e.args.get(1).and_then(|v| v.r()).and_then(|r| self.coords(r)).unwrap_or([0.0, 0.0, 1.0]),
                e.args.get(2).and_then(|v| v.r()).and_then(|r| self.coords(r)).unwrap_or([1.0, 0.0, 0.0]),
            ),
            "IFCAXIS2PLACEMENT2D" => {
                ([0.0, 0.0, 1.0], e.args.get(1).and_then(|v| v.r()).and_then(|r| self.coords(r)).unwrap_or([1.0, 0.0, 0.0]))
            }
            _ => return ID3,
        };
        let z = v3norm(z);
        let mut x = v3add(xr, v3mul(z, -v3dot(xr, z)));
        if (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]) < 1e-12 {
            x = if z[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
            x = v3add(x, v3mul(z, -v3dot(x, z)));
        }
        let x = v3norm(x);
        let y = v3cross(z, x);
        M3 { x, y, z, o: loc }
    }
    fn placement(&self, id: Option<u64>, depth: usize) -> M3 {
        let Some(id) = id else { return ID3 };
        if depth > 32 {
            return ID3;
        }
        if let Some(m) = self.place_memo.borrow().get(&id) {
            return *m;
        }
        let m = match self.get(id) {
            Some(e) if e.ty == "IFCLOCALPLACEMENT" => {
                let parent = self.placement(e.args.first().and_then(|v| v.r()), depth + 1);
                parent.then(&self.axis(e.args.get(1)))
            }
            _ => ID3,
        };
        self.place_memo.borrow_mut().insert(id, m);
        m
    }
    fn object_placement(&self, id: u64) -> M3 {
        self.placement(self.arg(id, 5).and_then(|v| v.r()), 0)
    }

    fn curve_points(&self, id: u64, depth: usize) -> Option<Vec<[f64; 2]>> {
        if depth > 16 {
            return None;
        }
        let e = self.get(id)?;
        let pt2 = |r: &V| r.r().and_then(|r| self.coords(r)).map(|c| [c[0], c[1]]);
        match e.ty.as_str() {
            "IFCPOLYLINE" => Some(e.args.first()?.list().iter().filter_map(pt2).collect()),
            "IFCINDEXEDPOLYCURVE" => {
                let pl = self.get(e.args.first()?.r()?)?;
                let coords: Vec<[f64; 2]> = pl
                    .args
                    .first()?
                    .list()
                    .iter()
                    .map(|c| {
                        let l = c.list();
                        [l.first().and_then(|v| v.f()).unwrap_or(0.0), l.get(1).and_then(|v| v.f()).unwrap_or(0.0)]
                    })
                    .collect();
                let segs = e.args.get(1).map(|v| v.list()).unwrap_or(&[]);
                if segs.is_empty() {
                    return Some(coords);
                }
                let mut out: Vec<[f64; 2]> = Vec::new();
                for s in segs {
                    if let V::Typed(_, a) = s {
                        for ix in a.first().map(|v| v.list()).unwrap_or(&[]) {
                            if let Some(k) = ix.f() {
                                if let Some(c) = coords.get((k as usize).wrapping_sub(1)) {
                                    if out.last() != Some(c) {
                                        out.push(*c);
                                    }
                                }
                            }
                        }
                    }
                }
                Some(out)
            }
            "IFCCOMPOSITECURVE" => {
                let mut out: Vec<[f64; 2]> = Vec::new();
                for s in e.args.first()?.list() {
                    let seg = self.get(s.r()?)?;
                    let same = seg.args.get(1).and_then(|v| v.e()).is_none_or(|v| v != "F");
                    let mut pts = self.curve_points(seg.args.get(2)?.r()?, depth + 1)?;
                    if !same {
                        pts.reverse();
                    }
                    for p in pts {
                        if out.last() != Some(&p) {
                            out.push(p);
                        }
                    }
                }
                Some(out)
            }
            "IFCTRIMMEDCURVE" => {
                let t: Vec<[f64; 2]> = [e.args.get(1), e.args.get(2)]
                    .iter()
                    .filter_map(|v| v.map(|v| v.list()).and_then(|l| l.iter().find_map(pt2)))
                    .collect();
                (t.len() == 2).then_some(t)
            }
            _ => None,
        }
    }

    fn profile_points(&self, id: u64, depth: usize) -> Option<Vec<[f64; 2]>> {
        if depth > 8 {
            return None;
        }
        let e = self.get(id)?;
        let m = self.axis(e.args.get(2));
        let tf = |p: [f64; 2]| {
            let q = m.pt([p[0], p[1], 0.0]);
            [q[0], q[1]]
        };
        let t = e.ty.as_str();
        if t.starts_with("IFCRECTANGLE") || t == "IFCROUNDEDRECTANGLEPROFILEDEF" {
            let (x, y) = (e.args.get(3)?.f()? / 2.0, e.args.get(4)?.f()? / 2.0);
            return Some(vec![tf([-x, -y]), tf([x, -y]), tf([x, y]), tf([-x, y])]);
        }
        match t {
            "IFCARBITRARYCLOSEDPROFILEDEF" | "IFCARBITRARYPROFILEDEFWITHVOIDS" => {
                let mut pts = self.curve_points(e.args.get(2)?.r()?, 0)?;
                if pts.len() > 1 && pts.first() == pts.last() {
                    pts.pop();
                }
                Some(pts)
            }
            "IFCCIRCLEPROFILEDEF" | "IFCCIRCLEHOLLOWPROFILEDEF" => {
                let r = e.args.get(3)?.f()?;
                Some(
                    (0..24)
                        .map(|k| {
                            let a = k as f64 / 24.0 * std::f64::consts::TAU;
                            tf([r * a.cos(), r * a.sin()])
                        })
                        .collect(),
                )
            }
            "IFCDERIVEDPROFILEDEF" => self.profile_points(e.args.get(2)?.r()?, depth + 1),
            _ => None,
        }
    }

    /// Footprint of a representation item in world coordinates: (polygon xy, z bottom, height, rect profile y-dim).
    fn item_shape(&self, id: u64, m: &M3, depth: usize) -> Option<Shape3> {
        if depth > 12 {
            return None;
        }
        let e = self.get(id)?;
        match e.ty.as_str() {
            "IFCEXTRUDEDAREASOLID" => {
                let prof = e.args.first()?.r()?;
                let mm = m.then(&self.axis(e.args.get(1)));
                let pts2 = self.profile_points(prof, 0)?;
                let dir = e.args.get(2).and_then(|v| v.r()).and_then(|r| self.coords(r)).unwrap_or([0.0, 0.0, 1.0]);
                let depth_v = e.args.get(3)?.f()?;
                let world: Vec<[f64; 3]> = pts2.iter().map(|p| mm.pt([p[0], p[1], 0.0])).collect();
                let z0 = world.iter().map(|p| p[2]).fold(f64::MAX, f64::min);
                let wd = mm.vec(v3norm(dir));
                let h = depth_v * wd[2].abs();
                let ydim = (self.ty(prof).starts_with("IFCRECTANGLE")).then(|| self.arg(prof, 4).and_then(|v| v.f())).flatten();
                let zb = if wd[2] < 0.0 { z0 - h } else { z0 };
                Some((world, zb, Some(h), ydim))
            }
            "IFCBOOLEANCLIPPINGRESULT" | "IFCBOOLEANRESULT" => self.item_shape(e.args.get(1)?.r()?, m, depth + 1),
            "IFCMAPPEDITEM" => {
                let src = self.get(e.args.first()?.r()?)?;
                let origin = self.axis(src.args.first());
                let target = e.args.get(1).and_then(|v| v.r()).map(|t| self.operator(t)).unwrap_or(ID3);
                let mm = m.then(&target).then(&origin);
                let rep = self.get(src.args.get(1)?.r()?)?;
                rep.args.get(3)?.list().iter().find_map(|it| self.item_shape(it.r()?, &mm, depth + 1))
            }
            "IFCFACETEDBREP" | "IFCFACETEDBREPWITHVOIDS" | "IFCSHELLBASEDSURFACEMODEL" | "IFCFACEBASEDSURFACEMODEL" => {
                let mut loops: Vec<Vec<[f64; 3]>> = Vec::new();
                let shells: Vec<u64> = match e.args.first()? {
                    V::Ref(r) => vec![*r],
                    V::List(l) => l.iter().filter_map(|v| v.r()).collect(),
                    _ => vec![],
                };
                for sh in shells {
                    for f in self.arg(sh, 0).map(|v| v.list()).unwrap_or(&[]) {
                        for b in f.r().and_then(|f| self.arg(f, 0)).map(|v| v.list()).unwrap_or(&[]) {
                            if let Some(lp) = b.r().and_then(|b| self.arg(b, 0)).and_then(|v| v.r()) {
                                if self.ty(lp) == "IFCPOLYLOOP" {
                                    let pts: Vec<[f64; 3]> = self
                                        .arg(lp, 0)
                                        .map(|v| v.list())
                                        .unwrap_or(&[])
                                        .iter()
                                        .filter_map(|p| p.r().and_then(|r| self.coords(r)))
                                        .map(|c| m.pt(c))
                                        .collect();
                                    loops.push(pts);
                                }
                            }
                        }
                    }
                }
                points_shape(loops)
            }
            "IFCTRIANGULATEDFACESET" | "IFCPOLYGONALFACESET" => {
                let pl = self.get(e.args.first()?.r()?)?;
                let pts: Vec<[f64; 3]> = pl
                    .args
                    .first()?
                    .list()
                    .iter()
                    .map(|c| {
                        let l = c.list();
                        let g = |i: usize| l.get(i).and_then(|v| v.f()).unwrap_or(0.0);
                        m.pt([g(0), g(1), g(2)])
                    })
                    .collect();
                points_shape(vec![pts])
            }
            "IFCPOLYLINE" | "IFCINDEXEDPOLYCURVE" | "IFCCOMPOSITECURVE" => {
                let pts = self.curve_points(id, 0)?;
                let world: Vec<[f64; 3]> = pts.iter().map(|p| m.pt([p[0], p[1], 0.0])).collect();
                let z0 = world.iter().map(|p| p[2]).fold(f64::MAX, f64::min);
                Some((world, z0, None, None))
            }
            "IFCGEOMETRICCURVESET" | "IFCGEOMETRICSET" => e.args.first()?.list().iter().find_map(|v| self.item_shape(v.r()?, m, depth + 1)),
            _ => None,
        }
    }

    fn operator(&self, id: u64) -> M3 {
        let Some(e) = self.get(id) else { return ID3 };
        let d = |i: usize| e.args.get(i).and_then(|v| v.r()).and_then(|r| self.coords(r));
        let x = d(0).map(v3norm).unwrap_or([1.0, 0.0, 0.0]);
        let y = d(1).map(v3norm).unwrap_or([0.0, 1.0, 0.0]);
        let o = d(2).unwrap_or([0.0; 3]);
        let s = e.args.get(3).and_then(|v| v.f()).unwrap_or(1.0);
        let z = d(4).map(v3norm).unwrap_or_else(|| v3cross(x, y));
        M3 { x: v3mul(x, s), y: v3mul(y, s), z: v3mul(z, s), o }
    }

    /// Representations of a product by identifier.
    fn reps(&self, id: u64) -> Vec<(String, Vec<u64>)> {
        let Some(pds) = self.arg(id, 6).and_then(|v| v.r()) else { return vec![] };
        self.arg(pds, 2)
            .map(|v| v.list())
            .unwrap_or(&[])
            .iter()
            .filter_map(|r| {
                let r = r.r()?;
                let ident = self.arg(r, 1).and_then(|v| v.s()).unwrap_or("").to_string();
                let items = self.arg(r, 3)?.list().iter().filter_map(|v| v.r()).collect();
                Some((ident, items))
            })
            .collect()
    }

    fn product_shape(&self, id: u64) -> Option<Shape3> {
        let m = self.object_placement(id);
        let reps = self.reps(id);
        for want in ["FootPrint", "Body", ""] {
            for (ident, items) in &reps {
                if !want.is_empty() && !ident.eq_ignore_ascii_case(want) {
                    continue;
                }
                if want.is_empty() && ident.eq_ignore_ascii_case("Axis") {
                    continue;
                }
                for it in items {
                    if let Some(mut s) = self.item_shape(*it, &m, 0) {
                        if s.0.len() >= 3 {
                            if want == "FootPrint" {
                                // Height from the body when available.
                                if let Some(b) = reps
                                    .iter()
                                    .filter(|r| r.0.eq_ignore_ascii_case("Body"))
                                    .flat_map(|r| r.1.iter())
                                    .find_map(|it| self.item_shape(*it, &m, 0))
                                {
                                    s.2 = b.2;
                                    s.1 = b.1;
                                }
                            }
                            return Some(s);
                        }
                    }
                }
            }
        }
        None
    }

    fn axis_line(&self, id: u64) -> Option<([f64; 3], [f64; 3])> {
        let m = self.object_placement(id);
        for (ident, items) in self.reps(id) {
            if !ident.eq_ignore_ascii_case("Axis") {
                continue;
            }
            for it in items {
                let pts = self.curve_points(it, 0)?;
                if pts.len() >= 2 {
                    let a = m.pt([pts[0][0], pts[0][1], 0.0]);
                    let b = m.pt([pts[pts.len() - 1][0], pts[pts.len() - 1][1], 0.0]);
                    return Some((a, b));
                }
            }
        }
        None
    }
}

fn points_shape(loops: Vec<Vec<[f64; 3]>>) -> Option<Shape3> {
    let all: Vec<[f64; 3]> = loops.iter().flatten().copied().collect();
    if all.len() < 3 {
        return None;
    }
    let z0 = all.iter().map(|p| p[2]).fold(f64::MAX, f64::min);
    let z1 = all.iter().map(|p| p[2]).fold(f64::MIN, f64::max);
    let tol = ((z1 - z0) * 0.01).max(1e-6);
    let bottoms: Vec<&Vec<[f64; 3]>> = loops.iter().filter(|l| l.len() >= 3 && l.iter().all(|p| (p[2] - z0).abs() <= tol)).collect();
    let poly: Vec<[f64; 3]> = if bottoms.len() == 1 {
        bottoms[0].clone()
    } else {
        let flat: Vec<P> = all.iter().map(|p| [p[0], p[1]]).collect();
        geom::convex_hull(&flat).into_iter().map(|p| [p[0], p[1], z0]).collect()
    };
    Some((poly, z0, Some(z1 - z0), None))
}

fn length_unit_m(m: &Model) -> (f64, String) {
    for ua in m.of_type(&["IFCUNITASSIGNMENT"]) {
        for u in m.arg(ua, 0).map(|v| v.list()).unwrap_or(&[]) {
            let Some(uid) = u.r() else { continue };
            let Some(e) = m.get(uid) else { continue };
            if e.args.get(1).and_then(|v| v.e()) != Some("LENGTHUNIT") {
                continue;
            }
            if let Some(f) = si_factor(m, uid) {
                let name = match e.ty.as_str() {
                    "IFCSIUNIT" => {
                        let pre = e.args.get(2).and_then(|v| v.e()).unwrap_or("").to_lowercase();
                        format!("{}metre", pre)
                    }
                    _ => e.args.get(2).and_then(|v| v.s()).unwrap_or("converted unit").to_lowercase(),
                };
                return (f, name);
            }
        }
    }
    (f64::NAN, String::new())
}

fn si_factor(m: &Model, uid: u64) -> Option<f64> {
    let e = m.get(uid)?;
    match e.ty.as_str() {
        "IFCSIUNIT" => {
            if e.args.get(3).and_then(|v| v.e()) != Some("METRE") {
                return None;
            }
            let pre = match e.args.get(2).and_then(|v| v.e()) {
                Some("MILLI") => 1e-3,
                Some("CENTI") => 1e-2,
                Some("DECI") => 1e-1,
                Some("KILO") => 1e3,
                Some("MICRO") => 1e-6,
                _ => 1.0,
            };
            Some(pre)
        }
        "IFCCONVERSIONBASEDUNIT" => {
            let name = e.args.get(2).and_then(|v| v.s()).unwrap_or("").to_uppercase();
            let by_name = match name.as_str() {
                "FOOT" | "FEET" => Some(0.3048),
                "INCH" => Some(0.0254),
                "YARD" => Some(0.9144),
                _ => None,
            };
            let mwu = e.args.get(3).and_then(|v| v.r()).and_then(|r| m.get(r));
            let calc = mwu.and_then(|w| Some(w.args.first()?.f()? * si_factor(m, w.args.get(1)?.r()?)?));
            calc.or(by_name)
        }
        _ => None,
    }
}

const WALLS: &[&str] = &["IFCWALL", "IFCWALLSTANDARDCASE", "IFCWALLELEMENTEDCASE", "IFCCURTAINWALL"];
const DOORS: &[&str] = &["IFCDOOR", "IFCDOORSTANDARDCASE"];
const WINDOWS: &[&str] = &["IFCWINDOW", "IFCWINDOWSTANDARDCASE"];

pub fn import(bytes: &[u8]) -> Result<FloorPlan, ImportError> {
    let (ents, bad, schema) = parse_step(bytes).map_err(|d| ImportError::Malformed { format: "IFC", detail: d })?;
    if ents.is_empty() {
        return Err(ImportError::Malformed { format: "IFC", detail: "no entities could be read from the DATA section".into() });
    }
    let m = Model { e: ents, place_memo: Default::default() };
    let mut warnings = Vec::new();
    if bad > 0 {
        warnings.push(format!("{bad} IFC record(s) could not be read and were skipped."));
    }
    let (mut unit_m, unit_name) = length_unit_m(&m);
    let units_note;
    let spaces = m.of_type(&["IFCSPACE"]);
    let walls = m.of_type(WALLS);
    if !unit_m.is_finite() {
        // Guess from size: mm models are thousands of units across.
        let mut ext = 0.0f64;
        for id in spaces.iter().chain(walls.iter()) {
            if let Some(s) = m.product_shape(*id) {
                for p in s.0 {
                    ext = ext.max(p[0].abs()).max(p[1].abs());
                }
            }
        }
        unit_m = if ext > 300.0 { 0.001 } else { 1.0 };
        units_note = format!("IFC has no length unit; assumed {}", if unit_m < 0.01 { "millimetres" } else { "metres" });
        warnings.push(format!(
            "The IFC file does not declare a length unit, so {} were assumed from the model size.",
            if unit_m < 0.01 { "millimetres" } else { "metres" }
        ));
    } else {
        units_note = format!("IFC length unit {unit_name}{}", if schema.is_empty() { String::new() } else { format!(", schema {schema}") });
    }
    let s = unit_m * 3.280_84;
    let plan_pt = |p: [f64; 3]| -> P { [p[0] * s, -p[1] * s] };

    // Storeys.
    let mut storeys: Vec<(u64, String, f64)> = m
        .of_type(&["IFCBUILDINGSTOREY"])
        .into_iter()
        .map(|id| {
            let name = m
                .arg(id, 2)
                .and_then(|v| v.s())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| m.arg(id, 7).and_then(|v| v.s()))
                .unwrap_or("Storey")
                .to_string();
            let elev = m.arg(id, 9).and_then(|v| v.f()).unwrap_or_else(|| m.object_placement(id).o[2]);
            (id, name, elev * s)
        })
        .collect();
    storeys.sort_by(|a, b| a.2.total_cmp(&b.2));
    let mut parent: HashMap<u64, u64> = HashMap::new();
    for rel in m.of_type(&["IFCRELCONTAINEDINSPATIALSTRUCTURE"]) {
        if let Some(st) = m.arg(rel, 5).and_then(|v| v.r()) {
            for el in m.arg(rel, 4).map(|v| v.list()).unwrap_or(&[]) {
                if let Some(e) = el.r() {
                    parent.insert(e, st);
                }
            }
        }
    }
    for rel in m.of_type(&["IFCRELAGGREGATES"]) {
        if let Some(st) = m.arg(rel, 4).and_then(|v| v.r()) {
            for el in m.arg(rel, 5).map(|v| v.list()).unwrap_or(&[]) {
                if let Some(e) = el.r() {
                    parent.entry(e).or_insert(st);
                }
            }
        }
    }
    let storey_ids: Vec<u64> = storeys.iter().map(|s| s.0).collect();
    let storey_of = |id: u64, z_ft: f64| -> usize {
        let mut cur = id;
        for _ in 0..8 {
            match parent.get(&cur) {
                Some(p) => {
                    if let Some(i) = storey_ids.iter().position(|s| s == p) {
                        return i;
                    }
                    cur = *p;
                }
                None => break,
            }
        }
        // By elevation: highest storey at or below z (+0.5 ft).
        storeys.iter().rposition(|s| s.2 <= z_ft + 0.5).unwrap_or(0)
    };
    let nlev = storeys.len().max(1);
    let mut levels: Vec<RawLevel> = (0..nlev)
        .map(|i| RawLevel {
            name: storeys.get(i).map(|s| s.1.clone()).unwrap_or_else(|| "Level 1".into()),
            elevation: storeys.get(i).map(|s| s.2).unwrap_or(0.0),
            ..Default::default()
        })
        .collect();

    // Spaces.
    let mut no_shape = 0;
    for &id in &spaces {
        let name = m
            .arg(id, 7)
            .and_then(|v| v.s())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| m.arg(id, 2).and_then(|v| v.s()))
            .map(|s| s.trim().to_string());
        let Some((poly, z0, h, _)) = m.product_shape(id) else {
            no_shape += 1;
            continue;
        };
        let li = storey_of(id, z0 * s);
        let p: Vec<P> = poly.iter().map(|q| plan_pt(*q)).collect();
        levels[li].rooms.push(RawRoom {
            name: name.map(|n| super::names::normalize_room_name(&n).unwrap_or(n)),
            poly: p,
            height: h.map(|h| h * s),
        });
    }
    if no_shape > 0 {
        warnings.push(format!("{no_shape} IfcSpace(s) have no footprint geometry this importer understands and were skipped."));
    }

    // Walls.
    let mut wall_skip = 0;
    for &id in &walls {
        let shape = m.product_shape(id);
        let axis = m.axis_line(id);
        let z0 = shape.as_ref().map(|s| s.1).or(axis.map(|a| a.0[2])).unwrap_or(0.0);
        let li = storey_of(id, z0 * s);
        let h = shape.as_ref().and_then(|s| s.2).map(|h| h * s);
        let wall = match (&axis, &shape) {
            (Some((a, b)), sh) => {
                let (pa, pb) = (plan_pt(*a), plan_pt(*b));
                let l = geom::dist(pa, pb);
                let t = match sh {
                    Some(shp) if shp.3.is_some() => shp.3.unwrap_or(0.0) * s,
                    Some(shp) if l > 0.0 => geom::area(&shp.0.iter().map(|q| plan_pt(*q)).collect::<Vec<_>>()) / l,
                    _ => 0.0,
                };
                Some(RawWall { a: pa, b: pb, thickness: t, height: h })
            }
            (None, Some(sh)) => {
                let poly: Vec<P> = sh.0.iter().map(|q| plan_pt(*q)).collect();
                oriented_wall(&poly).map(|(a, b, t)| RawWall { a, b, thickness: t, height: h })
            }
            _ => None,
        };
        match wall {
            Some(w) => levels[li].walls.push(w),
            None => wall_skip += 1,
        }
        if let Some(sh) = &shape {
            let poly: Vec<P> = sh.0.iter().map(|q| plan_pt(*q)).collect();
            for k in 0..poly.len() {
                levels[li].aux_lines.push((poly[k], poly[(k + 1) % poly.len()]));
            }
        }
    }
    if wall_skip > 0 {
        warnings.push(format!("{wall_skip} wall(s) had no usable axis or footprint and were skipped."));
    }

    // Doors and windows.
    let mut fills: HashMap<u64, u64> = HashMap::new();
    for rel in m.of_type(&["IFCRELFILLSELEMENT"]) {
        if let (Some(op), Some(el)) = (m.arg(rel, 4).and_then(|v| v.r()), m.arg(rel, 5).and_then(|v| v.r())) {
            fills.insert(el, op);
        }
    }
    for (kind, tys) in [(OpeningKind::Door, DOORS), (OpeningKind::Window, WINDOWS)] {
        for id in m.of_type(tys) {
            let pl = m.object_placement(id);
            let oh = m.arg(id, 8).and_then(|v| v.f()).map(|v| v * s);
            let ow = m.arg(id, 9).and_then(|v| v.f()).map(|v| v * s);
            let opening_shape = fills.get(&id).and_then(|op| m.product_shape(*op));
            let own_shape = m.product_shape(id);
            let (center, z_bottom, width_guess) = if let Some(sh) = opening_shape.as_ref().or(own_shape.as_ref()) {
                let poly: Vec<P> = sh.0.iter().map(|q| plan_pt(*q)).collect();
                let bb = geom::bbox(&poly).unwrap_or([0.0; 4]);
                let c = [(bb[0] + bb[2]) * 0.5, (bb[1] + bb[3]) * 0.5];
                (c, sh.1 * s, Some((bb[2] - bb[0]).max(bb[3] - bb[1])))
            } else {
                let w = ow.unwrap_or(3.0) / s;
                let c = pl.pt([w * 0.5, 0.0, 0.0]);
                (plan_pt(c), pl.o[2] * s, None)
            };
            let Some(width) = ow.or(width_guess) else { continue };
            let li = storey_of(id, z_bottom);
            let elev = levels[li].elevation;
            let sill = (z_bottom - elev).max(0.0);
            levels[li].openings.push(RawOpening {
                kind,
                at: center,
                width,
                height: oh,
                sill: Some(if kind == OpeningKind::Door { 0.0 } else { sill }),
                dir: None,
            });
        }
    }

    let total_rooms: usize = levels.iter().map(|l| l.rooms.len()).sum();
    let total_walls: usize = levels.iter().map(|l| l.walls.len()).sum();
    if spaces.is_empty() {
        if total_walls == 0 {
            return Err(ImportError::NoGeometry { format: "IFC", detail: "it has no IfcSpace rooms and no IfcWall walls".into() });
        }
        warnings.push("The IFC file has no IfcSpace rooms, so rooms were found from the wall outlines.".into());
    } else if total_rooms == 0 && total_walls == 0 {
        return Err(ImportError::NoGeometry {
            format: "IFC",
            detail: "none of its spaces or walls have geometry this importer understands".into(),
        });
    }
    for l in &mut levels {
        let hs: Vec<f64> = l.walls.iter().filter_map(|w| w.height).collect();
        l.wall_height = geom::median(&hs);
    }
    levels.retain(|l| !l.is_empty());
    let raw = RawPlan { source: "ifc".into(), units_note, warnings, levels };
    Ok(build::build(raw, &BuildOpts { doorways_from_gaps: false, ..Default::default() }))
}

/// Long axis of a wall footprint: (a, b, thickness).
fn oriented_wall(poly: &[P]) -> Option<(P, P, f64)> {
    let n = poly.len();
    if n < 3 {
        return None;
    }
    let (mut best, mut bl) = (geom::sub(poly[1], poly[0]), 0.0);
    for i in 0..n {
        let d = geom::sub(poly[(i + 1) % n], poly[i]);
        if geom::len(d) > bl {
            bl = geom::len(d);
            best = d;
        }
    }
    let u = geom::norm(best);
    let v = geom::perp(u);
    let (mut u0, mut u1, mut v0, mut v1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for p in poly {
        let (a, b) = (geom::dot(*p, u), geom::dot(*p, v));
        u0 = u0.min(a);
        u1 = u1.max(a);
        v0 = v0.min(b);
        v1 = v1.max(b);
    }
    let vm = (v0 + v1) * 0.5;
    Some((geom::add(geom::mul(u, u0), geom::mul(v, vm)), geom::add(geom::mul(u, u1), geom::mul(v, vm)), v1 - v0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_values() {
        let src = b"ISO-10303-21;\nHEADER;FILE_SCHEMA(('IFC4'));ENDSEC;\nDATA;\n#1=IFCCARTESIANPOINT((1.,2.5E1,-3.));\n#2=IFCSPACE('g',$,'K\\X2\\00FC\\X0\\che',$,$,#3,$,'It''s',.ELEMENT.,.INTERNAL.,$);\nENDSEC;END-ISO-10303-21;";
        let (e, bad, schema) = parse_step(src).unwrap();
        assert_eq!(bad, 0);
        assert_eq!(schema, "IFC4");
        let p = &e[&1].args[0];
        assert_eq!(p.list()[1].f(), Some(25.0));
        assert_eq!(e[&2].args[2].s(), Some("K\u{fc}che"));
        assert_eq!(e[&2].args[7].s(), Some("It's"));
    }
}
