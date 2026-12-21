//! SVG floor plans: lines, polylines, polygons, rects, paths (with curves and
//! arcs flattened), `<use>` references, nested transforms and `<text>` labels.
//!
//! Element roles come from id / class / Inkscape layer labels / data-name:
//! "wall", "door", "window", "room" / "space", "furniture"; dimension and
//! annotation groups are ignored. Units come from `width`/`height` with
//! physical units plus `viewBox`, a `data-units` attribute, or a scale note
//! ("1:50", `1/4" = 1'-0"`). Unitless drawings are scaled from door widths,
//! dimension labels or typical room sizes, with a warning.

use std::collections::HashMap;

use roxmltree::{Document, Node, ParsingOptions};

use super::build::{self, BuildOpts, Label, RawLevel, RawPlan, RawRoom, RawWall, Symbol};
use super::geom::*;
use super::model::{FloorPlan, OpeningKind};
use super::names;
use super::ImportError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    None,
    Wall,
    Door,
    Window,
    Room,
    Furniture,
    Ignore,
}

fn role_of_str(s: &str) -> Option<Role> {
    let l = s.to_lowercase();
    if l.is_empty() {
        return None;
    }
    if l.contains("door") || l.contains("porte") {
        Some(Role::Door)
    } else if l.contains("window") || l.contains("glaz") || l.contains("fenetre") {
        Some(Role::Window)
    } else if l.contains("wall") || l.contains("mur") {
        Some(Role::Wall)
    } else if l.contains("furn") || l.contains("fixture") || l.contains("appliance") {
        Some(Role::Furniture)
    } else if [
        "dim",
        "label",
        "text",
        "annot",
        "grid",
        "background",
        "legend",
        "title",
        "hatch",
        "note",
        "compass",
        "north",
        "scale",
        "measure",
    ]
    .iter()
    .any(|k| l.contains(k))
    {
        Some(Role::Ignore)
    } else if ["room", "space", "area", "zone", "floor"].iter().any(|k| l.contains(k)) {
        Some(Role::Room)
    } else {
        None
    }
}

fn attr_any<'a>(n: &Node<'a, 'a>, local: &str) -> Option<&'a str> {
    n.attributes().find(|a| a.name() == local).map(|a| a.value())
}

fn node_role(n: &Node) -> Option<Role> {
    for key in ["data-role", "data-type", "data-kind", "class", "label", "data-name", "id", "data-layer"] {
        if let Some(v) = attr_any(n, key) {
            if let Some(r) = role_of_str(v) {
                return Some(r);
            }
        }
    }
    None
}

fn style_map(n: &Node) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for key in ["display", "visibility", "stroke-width", "fill", "stroke", "font-size", "text-anchor"] {
        if let Some(v) = n.attribute(key) {
            m.insert(key.to_string(), v.trim().to_string());
        }
    }
    if let Some(st) = n.attribute("style") {
        for part in st.split(';') {
            if let Some((k, v)) = part.split_once(':') {
                m.insert(k.trim().to_lowercase(), v.trim().to_string());
            }
        }
    }
    m
}

/// "12.5mm" -> (12.5, "mm").
fn parse_len(s: &str) -> Option<(f64, String)> {
    let t = s.trim();
    let idx = t.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e' || c == 'E')).unwrap_or(t.len());
    let (num, unit) = t.split_at(idx);
    // Guard against 'e' eating into units like "em".
    let v: f64 = num.parse().ok()?;
    Some((v, unit.trim().to_lowercase()))
}

fn unit_mm(u: &str) -> Option<f64> {
    Some(match u {
        "mm" => 1.0,
        "cm" => 10.0,
        "in" => 25.4,
        "pt" => 25.4 / 72.0,
        "pc" => 25.4 / 6.0,
        "m" => 1000.0,
        "ft" => 304.8,
        _ => return None,
    })
}

fn nums(s: &str) -> Vec<f64> {
    let mut c = Cur { s: s.as_bytes(), i: 0 };
    let mut v = Vec::new();
    while let Some(x) = c.num() {
        v.push(x);
    }
    v
}

struct Cur<'a> {
    s: &'a [u8],
    i: usize,
}

impl Cur<'_> {
    fn skip(&mut self) {
        while self.i < self.s.len() && (self.s[self.i].is_ascii_whitespace() || self.s[self.i] == b',') {
            self.i += 1;
        }
    }
    fn cmd(&mut self) -> Option<u8> {
        self.skip();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() && c != b'e' && c != b'E' {
            self.i += 1;
            Some(c)
        } else {
            None
        }
    }
    fn at_num(&mut self) -> bool {
        self.skip();
        self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == b'-' || *c == b'+' || *c == b'.')
    }
    fn num(&mut self) -> Option<f64> {
        self.skip();
        let st = self.i;
        let s = self.s;
        let mut i = self.i;
        if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
            i += 1;
        }
        let mut digits = 0;
        while i < s.len() && s[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
        if i < s.len() && s[i] == b'.' {
            i += 1;
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
                digits += 1;
            }
        }
        if digits == 0 {
            return None;
        }
        if i < s.len() && (s[i] == b'e' || s[i] == b'E') {
            let mut j = i + 1;
            if j < s.len() && (s[j] == b'-' || s[j] == b'+') {
                j += 1;
            }
            if j < s.len() && s[j].is_ascii_digit() {
                while j < s.len() && s[j].is_ascii_digit() {
                    j += 1;
                }
                i = j;
            }
        }
        self.i = i;
        std::str::from_utf8(&s[st..i]).ok()?.parse().ok()
    }
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let c = *self.s.get(self.i)?;
        self.i += 1;
        match c {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }
}

fn arc_to(p0: P, rx: f64, ry: f64, phi_deg: f64, large: bool, sweep: bool, p1: P) -> Vec<P> {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx < 1e-12 || ry < 1e-12 || dist(p0, p1) < 1e-12 {
        return vec![p1];
    }
    let phi = phi_deg.to_radians();
    let h = rotate(mul(sub(p0, p1), 0.5), -phi);
    let lambda = h[0] * h[0] / (rx * rx) + h[1] * h[1] / (ry * ry);
    if lambda > 1.0 {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let num = rx * rx * ry * ry - rx * rx * h[1] * h[1] - ry * ry * h[0] * h[0];
    let den = rx * rx * h[1] * h[1] + ry * ry * h[0] * h[0];
    let mut coef = if den > 0.0 { (num / den).max(0.0).sqrt() } else { 0.0 };
    if large == sweep {
        coef = -coef;
    }
    let cp = [coef * rx * h[1] / ry, -coef * ry * h[0] / rx];
    let c = add(rotate(cp, phi), mid(p0, p1));
    let u = [(h[0] - cp[0]) / rx, (h[1] - cp[1]) / ry];
    let v = [(-h[0] - cp[0]) / rx, (-h[1] - cp[1]) / ry];
    let t1 = u[1].atan2(u[0]);
    let mut dt = cross(u, v).atan2(dot(u, v));
    if !sweep && dt > 0.0 {
        dt -= std::f64::consts::TAU;
    } else if sweep && dt < 0.0 {
        dt += std::f64::consts::TAU;
    }
    let n = ((dt.abs() / 10f64.to_radians()).ceil() as usize).clamp(2, 72);
    (1..=n)
        .map(|k| {
            let t = t1 + dt * k as f64 / n as f64;
            add(c, rotate([rx * t.cos(), ry * t.sin()], phi))
        })
        .collect()
}

fn cubic(p0: P, c1: P, c2: P, p1: P) -> Vec<P> {
    (1..=10)
        .map(|k| {
            let t = k as f64 / 10.0;
            let mt = 1.0 - t;
            add(add(mul(p0, mt * mt * mt), mul(c1, 3.0 * mt * mt * t)), add(mul(c2, 3.0 * mt * t * t), mul(p1, t * t * t)))
        })
        .collect()
}

fn quad(p0: P, c: P, p1: P) -> Vec<P> {
    (1..=8)
        .map(|k| {
            let t = k as f64 / 8.0;
            let mt = 1.0 - t;
            add(add(mul(p0, mt * mt), mul(c, 2.0 * mt * t)), mul(p1, t * t))
        })
        .collect()
}

/// Parses SVG path data into subpaths `(points, closed)`.
pub fn parse_path(d: &str) -> Vec<(Vec<P>, bool)> {
    let mut c = Cur { s: d.as_bytes(), i: 0 };
    let mut out: Vec<(Vec<P>, bool)> = Vec::new();
    let mut cur_path: Vec<P> = Vec::new();
    let mut pos: P = [0.0, 0.0];
    let mut start: P = [0.0, 0.0];
    let mut last_ctrl: Option<P> = None;
    let mut last_q: Option<P> = None;
    let mut cmd: u8 = 0;
    let flush = |cur: &mut Vec<P>, out: &mut Vec<(Vec<P>, bool)>, closed: bool| {
        if cur.len() >= 2 {
            out.push((std::mem::take(cur), closed));
        } else {
            cur.clear();
        }
    };
    let mut guard = 0;
    loop {
        guard += 1;
        if guard > 1_000_000 {
            break;
        }
        if let Some(k) = c.cmd() {
            cmd = k;
        } else if !c.at_num() || cmd == 0 {
            break;
        }
        let rel = cmd.is_ascii_lowercase();
        let base = if rel { pos } else { [0.0, 0.0] };
        let up = cmd.to_ascii_uppercase();
        match up {
            b'M' => {
                let (Some(x), Some(y)) = (c.num(), c.num()) else { break };
                flush(&mut cur_path, &mut out, false);
                pos = add(base, [x, y]);
                start = pos;
                cur_path.push(pos);
                cmd = if rel { b'l' } else { b'L' };
                last_ctrl = None;
                last_q = None;
            }
            b'L' => {
                let (Some(x), Some(y)) = (c.num(), c.num()) else { break };
                pos = add(base, [x, y]);
                cur_path.push(pos);
                last_ctrl = None;
                last_q = None;
            }
            b'H' => {
                let Some(x) = c.num() else { break };
                pos = [if rel { pos[0] + x } else { x }, pos[1]];
                cur_path.push(pos);
                last_ctrl = None;
                last_q = None;
            }
            b'V' => {
                let Some(y) = c.num() else { break };
                pos = [pos[0], if rel { pos[1] + y } else { y }];
                cur_path.push(pos);
                last_ctrl = None;
                last_q = None;
            }
            b'C' => {
                let v: Vec<f64> = (0..6).filter_map(|_| c.num()).collect();
                if v.len() < 6 {
                    break;
                }
                let c1 = add(base, [v[0], v[1]]);
                let c2 = add(base, [v[2], v[3]]);
                let p1 = add(base, [v[4], v[5]]);
                if cur_path.is_empty() {
                    cur_path.push(pos);
                }
                cur_path.extend(cubic(pos, c1, c2, p1));
                last_ctrl = Some(c2);
                last_q = None;
                pos = p1;
            }
            b'S' => {
                let v: Vec<f64> = (0..4).filter_map(|_| c.num()).collect();
                if v.len() < 4 {
                    break;
                }
                let c1 = last_ctrl.map(|lc| sub(mul(pos, 2.0), lc)).unwrap_or(pos);
                let c2 = add(base, [v[0], v[1]]);
                let p1 = add(base, [v[2], v[3]]);
                if cur_path.is_empty() {
                    cur_path.push(pos);
                }
                cur_path.extend(cubic(pos, c1, c2, p1));
                last_ctrl = Some(c2);
                last_q = None;
                pos = p1;
            }
            b'Q' => {
                let v: Vec<f64> = (0..4).filter_map(|_| c.num()).collect();
                if v.len() < 4 {
                    break;
                }
                let q = add(base, [v[0], v[1]]);
                let p1 = add(base, [v[2], v[3]]);
                if cur_path.is_empty() {
                    cur_path.push(pos);
                }
                cur_path.extend(quad(pos, q, p1));
                last_q = Some(q);
                last_ctrl = None;
                pos = p1;
            }
            b'T' => {
                let (Some(x), Some(y)) = (c.num(), c.num()) else { break };
                let q = last_q.map(|lq| sub(mul(pos, 2.0), lq)).unwrap_or(pos);
                let p1 = add(base, [x, y]);
                if cur_path.is_empty() {
                    cur_path.push(pos);
                }
                cur_path.extend(quad(pos, q, p1));
                last_q = Some(q);
                last_ctrl = None;
                pos = p1;
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(rot)) = (c.num(), c.num(), c.num()) else { break };
                let (Some(large), Some(sweep)) = (c.flag(), c.flag()) else { break };
                let (Some(x), Some(y)) = (c.num(), c.num()) else { break };
                let p1 = add(base, [x, y]);
                if cur_path.is_empty() {
                    cur_path.push(pos);
                }
                cur_path.extend(arc_to(pos, rx, ry, rot, large, sweep, p1));
                pos = p1;
                last_ctrl = None;
                last_q = None;
            }
            b'Z' => {
                flush(&mut cur_path, &mut out, true);
                pos = start;
                cmd = 0;
                last_ctrl = None;
                last_q = None;
                // A command letter must follow; implicit repeats after Z are invalid.
                if c.at_num() {
                    break;
                }
            }
            _ => break,
        }
    }
    flush(&mut cur_path, &mut out, false);
    out
}

fn parse_transform(s: &str) -> Affine {
    let mut t = Affine::IDENTITY;
    let mut rest = s;
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().trim_start_matches(',').trim().to_lowercase();
        let Some(close) = rest[open..].find(')') else { break };
        let args = nums(&rest[open + 1..open + close]);
        rest = &rest[open + close + 1..];
        let a = |i: usize, d: f64| args.get(i).copied().unwrap_or(d);
        let m = match name.as_str() {
            "translate" => Affine::translate(a(0, 0.0), a(1, 0.0)),
            "scale" => Affine::scale(a(0, 1.0), a(1, a(0, 1.0))),
            "rotate" => {
                let r = Affine::rotate(a(0, 0.0).to_radians());
                if args.len() >= 3 {
                    Affine::translate(a(1, 0.0), a(2, 0.0)).then_apply(&r).then_apply(&Affine::translate(-a(1, 0.0), -a(2, 0.0)))
                } else {
                    r
                }
            }
            "matrix" if args.len() >= 6 => Affine([args[0], args[1], args[2], args[3], args[4], args[5]]),
            "skewx" => Affine([1.0, 0.0, a(0, 0.0).to_radians().tan(), 1.0, 0.0, 0.0]),
            "skewy" => Affine([1.0, a(0, 0.0).to_radians().tan(), 0.0, 1.0, 0.0, 0.0]),
            _ => Affine::IDENTITY,
        };
        t = t.then_apply(&m);
    }
    t
}

#[derive(Clone, Copy)]
struct Ctx {
    t: Affine,
    role: Role,
    role_depth: usize,
    group: usize,
    stroke_w: f64,
    filled: bool,
    font: f64,
    anchor_mid: bool,
    /// Along-wall direction of a `<use>` symbol instance.
    inst_dir: Option<P>,
}

struct Prim {
    role: Role,
    pts: Vec<P>,
    closed: bool,
    stroke: f64,
    filled: bool,
    group: usize,
    name: Option<String>,
    dir: Option<P>,
}

#[derive(Default)]
struct Collected {
    prims: Vec<Prim>,
    texts: Vec<(String, P)>,
    images: usize,
    data_units: Option<String>,
}

fn auto_id(s: &str) -> bool {
    let l = s.to_lowercase();
    let stem = l.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-' || c == '_');
    stem.is_empty()
        || [
            "rect", "path", "polygon", "polyline", "g", "line", "text", "tspan", "use", "layer", "svg", "circle", "ellipse", "shape",
            "group", "object", "room", "space", "r", "id",
        ]
        .contains(&stem)
}

fn element_name(n: &Node) -> Option<String> {
    if let Some(t) = n.children().find(|c| c.has_tag_name("title")).and_then(|t| t.text()) {
        if let Some(s) = names::normalize_room_name(t) {
            return Some(s);
        }
    }
    for key in ["data-name", "aria-label", "label", "id"] {
        if let Some(v) = attr_any(n, key) {
            if auto_id(v) {
                continue;
            }
            let lower = v.to_lowercase();
            let stripped = ["room-", "room_", "space-", "space_", "room ", "rm-", "rm_"]
                .iter()
                .find_map(|p| lower.strip_prefix(p).map(|_| &v[p.len()..]))
                .unwrap_or(v);
            if let Some(s) = names::normalize_room_name(&stripped.replace(['-', '_'], " ")) {
                return Some(s);
            }
        }
    }
    None
}

fn walk(doc_ids: &HashMap<&str, Node>, n: Node, ctx: Ctx, depth: usize, out: &mut Collected, use_depth: usize) {
    if !n.is_element() {
        return;
    }
    let tag = n.tag_name().name();
    if matches!(
        tag,
        "defs"
            | "symbol"
            | "clipPath"
            | "mask"
            | "marker"
            | "pattern"
            | "metadata"
            | "title"
            | "desc"
            | "style"
            | "script"
            | "linearGradient"
            | "radialGradient"
            | "filter"
    ) && use_depth == 0
    {
        return;
    }
    let st = style_map(&n);
    if st.get("display").is_some_and(|v| v == "none") || st.get("visibility").is_some_and(|v| v == "hidden") {
        return;
    }
    if let Some(u) = attr_any(&n, "data-units") {
        out.data_units.get_or_insert_with(|| u.to_lowercase());
    }
    let mut c = ctx;
    if let Some(tr) = n.attribute("transform") {
        c.t = c.t.then_apply(&parse_transform(tr));
    }
    if let Some(r) = node_role(&n) {
        if !(r == Role::Room && matches!(c.role, Role::Door | Role::Window | Role::Furniture | Role::Wall)) {
            c.role = r;
            c.role_depth = depth;
            c.group = n.id().get_usize();
        }
    } else if depth == c.role_depth + 1 {
        c.group = n.id().get_usize();
    }
    if let Some(sw) = st.get("stroke-width").and_then(|v| parse_len(v)).map(|v| v.0) {
        c.stroke_w = sw;
    }
    if let Some(f) = st.get("fill") {
        c.filled = f != "none" && f != "transparent";
    }
    if let Some(fs) = st.get("font-size").and_then(|v| parse_len(v)).map(|v| v.0) {
        c.font = fs;
    }
    if let Some(a) = st.get("text-anchor") {
        c.anchor_mid = a == "middle";
    }
    let num = |k: &str| n.attribute(k).and_then(parse_len).map(|v| v.0).unwrap_or(0.0);
    let mut shapes: Vec<(Vec<P>, bool)> = Vec::new();
    match tag {
        "line" => shapes.push((vec![[num("x1"), num("y1")], [num("x2"), num("y2")]], false)),
        "polyline" | "polygon" => {
            let v = nums(n.attribute("points").unwrap_or(""));
            let pts: Vec<P> = v.as_chunks::<2>().0.iter().map(|c| [c[0], c[1]]).collect();
            shapes.push((pts, tag == "polygon"));
        }
        "rect" => {
            let (x, y, w, h) = (num("x"), num("y"), num("width"), num("height"));
            if w > 0.0 && h > 0.0 {
                shapes.push((vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]], true));
            }
        }
        "circle" | "ellipse" => {
            if matches!(c.role, Role::Door | Role::Window | Role::Furniture) {
                let (cx, cy) = (num("cx"), num("cy"));
                let (rx, ry) = if tag == "circle" { (num("r"), num("r")) } else { (num("rx"), num("ry")) };
                if rx > 0.0 && ry > 0.0 {
                    let pts = (0..24)
                        .map(|k| {
                            let a = k as f64 / 24.0 * std::f64::consts::TAU;
                            [cx + rx * a.cos(), cy + ry * a.sin()]
                        })
                        .collect();
                    shapes.push((pts, true));
                }
            }
        }
        "path" => shapes.extend(parse_path(n.attribute("d").unwrap_or(""))),
        "image" => out.images += 1,
        "text" => {
            let mut s = String::new();
            let mut first_pos: Option<P> = None;
            for d in n.descendants() {
                if d.is_text() {
                    let t = d.text().unwrap_or("").trim();
                    if !t.is_empty() {
                        if !s.is_empty() {
                            let new_line = d
                                .parent()
                                .is_some_and(|p| p.has_tag_name("tspan") && (p.attribute("y").is_some() || p.attribute("dy").is_some()));
                            s.push(if new_line { '\n' } else { ' ' });
                        }
                        s.push_str(t);
                    }
                }
                if first_pos.is_none() && d.is_element() {
                    let xs = d.attribute("x").map(nums).unwrap_or_default();
                    let ys = d.attribute("y").map(nums).unwrap_or_default();
                    if let (Some(x), Some(y)) = (xs.first(), ys.first()) {
                        first_pos = Some([*x, *y]);
                    }
                }
            }
            if !s.is_empty() {
                let p = first_pos.unwrap_or([0.0, 0.0]);
                let longest = s.lines().map(|l| l.chars().count()).max().unwrap_or(1) as f64;
                let w = if c.anchor_mid { 0.0 } else { longest * c.font * 0.3 };
                let center = c.t.apply([p[0] + w, p[1] - c.font * 0.35]);
                out.texts.push((s, center));
            }
            return;
        }
        "use" => {
            if use_depth < 8 {
                let href = n.attributes().find(|a| a.name() == "href").map(|a| a.value()).unwrap_or("");
                if let Some(target) = href.strip_prefix('#').and_then(|id| doc_ids.get(id)) {
                    let mut c2 = c;
                    c2.t = c.t.then_apply(&Affine::translate(num("x"), num("y")));
                    c2.inst_dir = Some(norm(c2.t.apply_vec([1.0, 0.0])));
                    if c2.role_depth + 1 == depth || node_role(&n).is_some() {
                        c2.group = n.id().get_usize();
                    }
                    if let Some(r) = node_role(target) {
                        if c2.role == Role::None || c2.role == Role::Room {
                            c2.role = r;
                            c2.group = n.id().get_usize();
                        }
                    }
                    if target.has_tag_name("symbol") || target.has_tag_name("svg") {
                        for ch in target.children() {
                            walk(doc_ids, ch, c2, depth + 1, out, use_depth + 1);
                        }
                    } else {
                        walk(doc_ids, *target, c2, depth + 1, out, use_depth + 1);
                    }
                }
            }
            return;
        }
        _ => {}
    }
    let name = if c.role == Role::Room && !shapes.is_empty() { element_name(&n) } else { None };
    for (pts, closed) in shapes {
        if pts.len() < 2 {
            continue;
        }
        let tp: Vec<P> = pts.iter().map(|p| c.t.apply(*p)).collect();
        out.prims.push(Prim {
            role: c.role,
            pts: tp,
            closed,
            stroke: c.stroke_w * c.t.mean_scale(),
            filled: c.filled,
            group: c.group,
            name: name.clone(),
            dir: c.inst_dir,
        });
    }
    let mut cc = c;
    if tag == "svg" && depth > 0 {
        cc.t = c.t.then_apply(&Affine::translate(num("x"), num("y")));
    }
    for ch in n.children() {
        walk(doc_ids, ch, cc, depth + 1, out, use_depth);
    }
}

/// Paper-to-real scale factor from notes like "1:50" or `1/4" = 1'-0"`.
fn scale_note(texts: &[(String, P)]) -> Option<(f64, String)> {
    for (t, _) in texts {
        let l = t.to_lowercase();
        if let Some(i) = l.find("1:") {
            let rest: String = l[i + 2..].chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            if let Ok(n) = rest.parse::<f64>() {
                if (2.0..=5000.0).contains(&n) {
                    return Some((n, format!("scale note 1:{rest}")));
                }
            }
        }
        if let Some(eq) = l.find('=') {
            let lhs = l[..eq].trim().trim_start_matches("scale").trim().trim_start_matches(':').trim();
            let rhs = l[eq + 1..].trim();
            if let (Some(paper_ft), Some(real_ft)) = (names::parse_length_ft(lhs), names::parse_length_ft(rhs)) {
                if paper_ft > 0.0 && real_ft > 0.0 {
                    return Some((real_ft / paper_ft, format!("scale note {}", t.trim())));
                }
            }
        }
    }
    None
}

struct Prepared {
    walls_center: Vec<(P, P, f64)>,
    face_lines: Vec<(P, P)>,
    rooms: Vec<(Option<String>, Vec<P>)>,
    symbols: Vec<Symbol>,
    texts: Vec<(String, P)>,
}

fn make_plan(p: &Prepared, s: f64, note: &str, warnings: &[String]) -> FloorPlan {
    let tf = |q: P| mul(q, s);
    let mut level = RawLevel { name: "Level 1".into(), ..Default::default() };
    level.walls = p.walls_center.iter().map(|&(a, b, t)| RawWall { a: tf(a), b: tf(b), thickness: t * s, height: None }).collect();
    level.face_lines = p.face_lines.iter().map(|&(a, b)| (tf(a), tf(b))).collect();
    level.rooms =
        p.rooms.iter().map(|(n, poly)| RawRoom { name: n.clone(), poly: poly.iter().map(|q| tf(*q)).collect(), height: None }).collect();
    level.rooms.retain(|r| area(&r.poly) >= 15.0);
    level.symbols =
        p.symbols.iter().map(|sy| Symbol { kind: sy.kind, pts: sy.pts.iter().map(|q| tf(*q)).collect(), dir: sy.dir }).collect();
    level.labels = p.texts.iter().map(|(t, q)| Label { text: t.clone(), at: tf(*q) }).collect();
    let raw = RawPlan { source: "svg".into(), units_note: note.to_string(), warnings: warnings.to_vec(), levels: vec![level] };
    build::build(raw, &BuildOpts::default())
}

pub fn import(bytes: &[u8]) -> Result<FloorPlan, ImportError> {
    let text = String::from_utf8_lossy(bytes);
    let opts = ParsingOptions { allow_dtd: true, ..Default::default() };
    let doc = Document::parse_with_options(&text, opts)
        .map_err(|e| ImportError::Malformed { format: "SVG", detail: format!("the XML is invalid ({e})") })?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return Err(ImportError::Malformed {
            format: "SVG",
            detail: format!("the root element is <{}>, not <svg>", root.tag_name().name()),
        });
    }
    let ids: HashMap<&str, Node> = doc.descendants().filter_map(|n| n.attribute("id").map(|id| (id, n))).collect();
    let mut col = Collected::default();
    let ctx = Ctx {
        t: Affine::IDENTITY,
        role: Role::None,
        role_depth: usize::MAX - 1,
        group: 0,
        stroke_w: 1.0,
        filled: false,
        font: 16.0,
        anchor_mid: false,
        inst_dir: None,
    };
    walk(&ids, root, ctx, 0, &mut col, 0);
    let mut warnings: Vec<String> = Vec::new();

    // Sort primitives by role.
    let any_wall = col.prims.iter().any(|p| p.role == Role::Wall);
    let mut prep =
        Prepared { walls_center: Vec::new(), face_lines: Vec::new(), rooms: Vec::new(), symbols: Vec::new(), texts: col.texts.clone() };
    let mut groups: Vec<(OpeningKind, usize, Vec<P>, Option<P>)> = Vec::new();
    for p in &col.prims {
        match p.role {
            Role::Wall | Role::None => {
                if p.role == Role::None && any_wall {
                    continue;
                }
                if p.role == Role::Wall && !p.filled && p.stroke > 0.0 {
                    for w in p.pts.windows(2) {
                        prep.walls_center.push((w[0], w[1], p.stroke));
                    }
                    if p.closed && p.pts.len() > 2 {
                        prep.walls_center.push((*p.pts.last().unwrap(), p.pts[0], p.stroke));
                    }
                } else {
                    for w in p.pts.windows(2) {
                        prep.face_lines.push((w[0], w[1]));
                    }
                    if p.closed && p.pts.len() > 2 {
                        prep.face_lines.push((*p.pts.last().unwrap(), p.pts[0]));
                    }
                }
            }
            Role::Room => {
                if p.closed && p.pts.len() >= 3 {
                    prep.rooms.push((p.name.clone(), p.pts.clone()));
                }
            }
            Role::Door | Role::Window => {
                let k = if p.role == Role::Door { OpeningKind::Door } else { OpeningKind::Window };
                match groups.iter_mut().find(|g| g.0 == k && g.1 == p.group) {
                    Some(g) => g.2.extend(p.pts.iter().copied()),
                    None => groups.push((k, p.group, p.pts.clone(), p.dir)),
                }
            }
            Role::Furniture | Role::Ignore => {}
        }
    }
    // Merge opening groups whose boxes touch.
    type Group = (OpeningKind, Vec<P>, [f64; 4], Option<P>);
    let mut merged: Vec<Group> = Vec::new();
    for (k, _, pts, dir) in groups {
        let Some(bb) = bbox(&pts) else { continue };
        let mut m = (k, pts, bb, dir);
        while let Some(h) =
            merged.iter().position(|g| g.0 == m.0 && g.2[0] <= m.2[2] && m.2[0] <= g.2[2] && g.2[1] <= m.2[3] && m.2[1] <= g.2[3])
        {
            let g = merged.swap_remove(h);
            m.1.extend(g.1);
            m.2 = [m.2[0].min(g.2[0]), m.2[1].min(g.2[1]), m.2[2].max(g.2[2]), m.2[3].max(g.2[3])];
        }
        merged.push(m);
    }
    prep.symbols = merged.into_iter().map(|(k, pts, _, dir)| Symbol { kind: k, pts, dir }).collect();

    if prep.walls_center.is_empty() && prep.face_lines.is_empty() && prep.rooms.is_empty() {
        let detail = if col.images > 0 {
            "it only contains an embedded picture. Import the picture itself so it can be read visually".to_string()
        } else {
            "it has no lines, shapes or paths that could be walls or rooms".to_string()
        };
        return Err(ImportError::NoGeometry { format: "SVG", detail });
    }
    if col.images > 0 {
        warnings.push(format!("{} embedded picture(s) in the SVG were ignored; only vector lines were read.", col.images));
    }

    // Units.
    let all: Vec<P> = prep
        .walls_center
        .iter()
        .flat_map(|w| [w.0, w.1])
        .chain(prep.face_lines.iter().flat_map(|s| [s.0, s.1]))
        .chain(prep.rooms.iter().flat_map(|r| r.1.iter().copied()))
        .collect();
    let extent = robust_extent(&all).map(|e| e[0].max(e[1])).unwrap_or(0.0);
    let wattr = root.attribute("width").and_then(parse_len);
    let vb = root.attribute("viewBox").map(nums).filter(|v| v.len() == 4 && v[2] > 0.0);
    let mm_per_uu: Option<f64> = match (&wattr, &vb) {
        (Some((w, u)), Some(v)) => unit_mm(u).map(|f| w * f / v[2]),
        (Some((_, u)), None) => unit_mm(u).map(|_| 25.4 / 96.0),
        _ => None,
    };
    let note_scale = scale_note(&col.texts);
    let mut scale: Option<(f64, String)> = None;
    if let Some(u) = col.data_units.as_deref() {
        let f = match u {
            "ft" | "feet" | "foot" => Some(1.0),
            "in" | "inch" | "inches" => Some(1.0 / 12.0),
            "m" | "meter" | "metre" | "meters" | "metres" => Some(3.280_84),
            "cm" => Some(1.0 / 30.48),
            "mm" => Some(1.0 / 304.8),
            _ => None,
        };
        if let Some(f) = f {
            scale = Some((f, format!("SVG data-units={u}")));
        }
    }
    if scale.is_none() {
        if let Some(mm) = mm_per_uu {
            let (factor, why) = note_scale.clone().unwrap_or((1.0, String::new()));
            let s = mm * factor / 304.8;
            let e = extent * s;
            let unit = wattr.as_ref().map(|w| w.1.clone()).unwrap_or_default();
            if (10.0..=600.0).contains(&e) {
                let how = if why.is_empty() {
                    format!("SVG size in {unit} with viewBox, drawn at full size")
                } else {
                    format!("SVG size in {unit} with viewBox and {why}")
                };
                scale = Some((s, how));
            } else if note_scale.is_none() {
                warnings.push(format!(
                    "The SVG is sized for paper ({:.0} mm across) and has no scale note, so its scale was estimated instead.",
                    extent * mm
                ));
            }
        }
    }
    let mut est_reason = String::new();
    let (s, note, estimated) = match scale {
        Some((s, n)) => (s, n, false),
        None => {
            let doors: Vec<f64> = prep
                .symbols
                .iter()
                .filter(|sy| sy.kind == OpeningKind::Door)
                .filter_map(|sy| bbox(&sy.pts).map(|b| (b[2] - b[0]).max(b[3] - b[1])))
                .collect();
            if let Some(d) = median(&doors).filter(|d| *d > 0.0) {
                est_reason = format!("{} door(s), median {:.0} units taken as 2.8 ft", doors.len(), d);
                (2.8 / d, format!("SVG unitless, scale estimated from door widths ({est_reason})"), true)
            } else if extent > 0.0 {
                est_reason = "overall size taken as 40 ft".into();
                (40.0 / extent, "SVG unitless, scale estimated from overall size".into(), true)
            } else {
                (1.0, "SVG unitless".into(), true)
            }
        }
    };
    let mut plan = make_plan(&prep, s, &note, &warnings);
    if estimated {
        // Refine with dimension labels, else typical room size.
        let mut ratios = Vec::new();
        for r in plan.rooms() {
            if let Some((a, b)) = r.dimension_hint.as_deref().and_then(names::parse_dims_ft) {
                let bb = r.bounds();
                let (mut m1, mut m2) = ((bb[2] - bb[0]) as f64, (bb[3] - bb[1]) as f64);
                let (mut h1, mut h2) = (a, b);
                if m1 > m2 {
                    std::mem::swap(&mut m1, &mut m2);
                }
                if h1 > h2 {
                    std::mem::swap(&mut h1, &mut h2);
                }
                if m1 > 0.0 && m2 > 0.0 {
                    ratios.push(h1 / m1);
                    ratios.push(h2 / m2);
                }
            }
        }
        let (factor, how) = if let Some(r) = median(&ratios) {
            (r, format!("{} dimension label(s)", ratios.len() / 2))
        } else if est_reason.starts_with("overall") && plan.room_count() >= 2 {
            let sides: Vec<f64> = plan.rooms().map(|r| (r.area_sqft() as f64).sqrt()).collect();
            (11.0 / median(&sides).unwrap_or(11.0), "typical room size (about 11 ft across)".to_string())
        } else {
            (1.0, String::new())
        };
        let mut final_s = s;
        let mut final_note = note.clone();
        if !how.is_empty() && (factor - 1.0).abs() > 0.01 && factor.is_finite() && factor > 0.0 {
            final_s = s * factor;
            final_note = format!("SVG unitless, scale estimated from {how}");
            plan = make_plan(&prep, final_s, &final_note, &warnings);
        } else if !how.is_empty() {
            final_note = format!("SVG unitless, scale estimated from {how}");
            plan.units_note = final_note.clone();
        }
        plan.warnings.insert(
            0,
            format!(
                "The SVG has no real-world units, so its scale was estimated ({}): 1 drawing unit = {:.4} ft. Check one known room size.",
                final_note.trim_start_matches("SVG unitless, scale estimated from ").trim_start_matches("SVG unitless"),
                final_s
            ),
        );
    }
    if build::plan_is_empty(&plan) {
        return Err(ImportError::NoGeometry { format: "SVG", detail: "no walls or rooms could be read".into() });
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_basic() {
        let p = parse_path("M0 0 H10 V10 h-10 z M 20,20 l5-5");
        assert_eq!(p.len(), 2);
        assert!(p[0].1);
        assert_eq!(p[0].0.len(), 4);
        assert_eq!(p[1].0[1], [25.0, 15.0]);
    }

    #[test]
    fn path_arc_flags_packed() {
        let p = parse_path("M0,0 a10 10 0 0110 10");
        let last = *p[0].0.last().unwrap();
        assert!((last[0] - 10.0).abs() < 1e-9 && (last[1] - 10.0).abs() < 1e-9);
    }

    #[test]
    fn transforms() {
        let t = parse_transform("translate(10 20) scale(2)");
        assert_eq!(t.apply([1.0, 1.0]), [12.0, 22.0]);
        let r = parse_transform("rotate(90 5 5)");
        let q = r.apply([10.0, 5.0]);
        assert!((q[0] - 5.0).abs() < 1e-9 && (q[1] - 10.0).abs() < 1e-9);
    }

    #[test]
    fn scale_notes() {
        let t = vec![("SCALE 1/4\" = 1'-0\"".to_string(), [0.0, 0.0])];
        assert!((scale_note(&t).unwrap().0 - 48.0).abs() < 1e-9);
        let t = vec![("Scale 1:50".to_string(), [0.0, 0.0])];
        assert!((scale_note(&t).unwrap().0 - 50.0).abs() < 1e-9);
    }
}
