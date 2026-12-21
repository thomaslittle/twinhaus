//! Tolerant ASCII DXF reader.
//!
//! Reads HEADER units, BLOCKS and ENTITIES: LINE, LWPOLYLINE, POLYLINE/VERTEX,
//! ARC, ELLIPSE, SPLINE (as polyline), TEXT, MTEXT, INSERT (+ATTRIB), with
//! nested block transforms and OCS mirroring. Door/window/furniture blocks
//! are recognised by block or layer name; everything else in a block is
//! expanded into the drawing.

use std::collections::HashMap;

use super::arrange::{self, Seg};
use super::build::{self, BuildOpts, Label, RawFurniture, RawLevel, RawPlan, RawRoom, Symbol};
use super::geom::*;
use super::model::{FloorPlan, OpeningKind};
use super::names;
use super::ImportError;

#[derive(Clone, Debug)]
enum Shape {
    Lines { pts: Vec<P>, closed: bool },
    Text { text: String, at: P },
    Insert { name: String, at: P, sx: f64, sy: f64, rot: f64, mirror: bool, attribs: Vec<(String, P)> },
}

#[derive(Clone, Debug)]
struct Ent {
    layer: String,
    shape: Shape,
}

struct Block {
    base: P,
    ents: Vec<Ent>,
}

struct RawEnt<'a> {
    kind: &'a str,
    g: Vec<(i32, &'a str)>,
}

impl<'a> RawEnt<'a> {
    fn f(&self, code: i32) -> Option<f64> {
        self.g.iter().find(|x| x.0 == code).and_then(|x| x.1.trim().parse().ok())
    }
    fn s(&self, code: i32) -> Option<&'a str> {
        self.g.iter().find(|x| x.0 == code).map(|x| x.1)
    }
    fn i(&self, code: i32) -> Option<i64> {
        self.f(code).map(|v| v as i64)
    }
    fn layer(&self) -> String {
        self.s(8).unwrap_or("0").trim().to_string()
    }
    fn mirrored(&self) -> bool {
        self.f(230).is_some_and(|z| z < 0.0)
    }
}

fn decode_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(), // Latin-1 / cp1252 approximation
    }
}

struct Pairs<'a> {
    v: Vec<(i32, &'a str)>,
    bad: usize,
}

fn read_pairs(text: &str) -> Pairs<'_> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut v = Vec::with_capacity(lines.len() / 2);
    let mut bad = 0;
    let mut i = 0;
    while i < lines.len() {
        let c = lines[i].trim();
        if c.is_empty() && i + 1 >= lines.len() {
            break;
        }
        match c.parse::<i32>() {
            Ok(code) => {
                if i + 1 >= lines.len() {
                    break; // truncated mid-pair; the missing EOF is reported later
                }
                v.push((code, lines[i + 1].trim()));
                i += 2;
            }
            Err(_) => {
                bad += 1;
                i += 1;
            }
        }
    }
    Pairs { v, bad }
}

/// Cleans MTEXT formatting and TEXT control codes.
fn clean_text(s: &str) -> String {
    let s = s
        .replace("%%d", "\u{b0}")
        .replace("%%D", "\u{b0}")
        .replace("%%p", "\u{b1}")
        .replace("%%P", "\u{b1}")
        .replace("%%c", "\u{2300}")
        .replace("%%C", "\u{2300}");
    let s = s.replace("%%u", "").replace("%%U", "").replace("%%o", "").replace("%%O", "");
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let n = chars[i + 1];
            match n {
                'P' | 'X' => {
                    out.push('\n');
                    i += 2;
                }
                '~' => {
                    out.push(' ');
                    i += 2;
                }
                '\\' | '{' | '}' => {
                    out.push(n);
                    i += 2;
                }
                'U' if i + 6 < chars.len() && chars[i + 2] == '+' => {
                    let hex: String = chars[i + 3..i + 7].iter().collect();
                    if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                        out.push(ch);
                    }
                    i += 7;
                }
                'S' => {
                    // Stacked fraction \S1/2; or \S1^2;
                    let mut j = i + 2;
                    while j < chars.len() && chars[j] != ';' {
                        out.push(if chars[j] == '^' || chars[j] == '#' { '/' } else { chars[j] });
                        j += 1;
                    }
                    i = j + 1;
                }
                'L' | 'l' | 'O' | 'o' | 'K' | 'k' | 'N' => i += 2,
                _ if n.is_ascii_alphabetic() => {
                    // \fArial|b0;  \H2.5x;  \C1;  \A1; ...
                    let mut j = i + 2;
                    while j < chars.len() && chars[j] != ';' {
                        j += 1;
                    }
                    i = j + 1;
                }
                _ => {
                    out.push(n);
                    i += 2;
                }
            }
        } else if c == '{' || c == '}' {
            i += 1;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

fn bulge_points(verts: &[(P, f64)], closed: bool) -> Vec<P> {
    let n = verts.len();
    let mut out = Vec::new();
    for i in 0..n {
        let (p0, b) = verts[i];
        let last = i + 1 == n;
        if last && !closed {
            out.push(p0);
            break;
        }
        let p1 = verts[(i + 1) % n].0;
        out.push(p0);
        if b.abs() > 1e-9 {
            let theta = 4.0 * b.atan();
            let d = dist(p0, p1);
            if d > 1e-12 {
                let r = d / (2.0 * (theta / 2.0).sin());
                let m = mid(p0, p1);
                let left = mul(perp(sub(p1, p0)), 1.0 / d);
                let c = add(m, mul(left, r * (theta / 2.0).cos()));
                let a0 = (p0[1] - c[1]).atan2(p0[0] - c[0]);
                let pts = arc_points(c, r.abs(), a0, theta);
                out.extend(pts[1..pts.len() - 1].iter().copied());
            }
        }
    }
    out
}

fn mirror_x(pts: &mut [P]) {
    for p in pts {
        p[0] = -p[0];
    }
}

fn text_center(e: &RawEnt, text: &str, mtext: bool) -> P {
    let p10 = [e.f(10).unwrap_or(0.0), e.f(20).unwrap_or(0.0)];
    let h = e.f(40).unwrap_or(1.0).abs().max(1e-9);
    let longest = text.lines().map(|l| l.chars().count()).max().unwrap_or(1) as f64;
    let nlines = text.lines().count().max(1) as f64;
    let w = longest * h * 0.6;
    let rot = if mtext {
        match (e.f(11), e.f(21)) {
            (Some(x), Some(y)) if x != 0.0 || y != 0.0 => y.atan2(x),
            _ => e.f(50).unwrap_or(0.0).to_radians(),
        }
    } else {
        e.f(50).unwrap_or(0.0).to_radians()
    };
    let u = [rot.cos(), rot.sin()];
    let v = perp(u);
    if mtext {
        let att = e.i(71).unwrap_or(1);
        let col = (att - 1) % 3; // 0 left, 1 centre, 2 right
        let row = (att - 1) / 3; // 0 top, 1 middle, 2 bottom
        let tall = h * nlines * 1.4;
        let dx = match col {
            0 => w * 0.5,
            1 => 0.0,
            _ => -w * 0.5,
        };
        let dy = match row {
            0 => -tall * 0.5,
            1 => 0.0,
            _ => tall * 0.5,
        };
        return add(p10, add(mul(u, dx), mul(v, dy)));
    }
    let h72 = e.i(72).unwrap_or(0);
    let v73 = e.i(73).unwrap_or(0);
    let p11 = match (e.f(11), e.f(21)) {
        (Some(x), Some(y)) => Some([x, y]),
        _ => None,
    };
    match (h72, p11) {
        (1 | 4, Some(p)) => add(p, mul(v, if v73 == 2 || h72 == 4 { 0.0 } else { h * 0.5 })),
        (2, Some(p)) => add(p, add(mul(u, -w * 0.5), mul(v, h * 0.5))),
        (3 | 5, Some(p)) => mid(p10, p),
        _ => add(p10, add(mul(u, w * 0.5), mul(v, h * 0.5))),
    }
}

fn parse_entities(raw: &[RawEnt]) -> (Vec<Ent>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0;
    let mut i = 0;
    while i < raw.len() {
        let e = &raw[i];
        let layer = e.layer();
        let mirror = e.mirrored();
        i += 1;
        match e.kind {
            "LINE" => {
                let a = [e.f(10).unwrap_or(0.0), e.f(20).unwrap_or(0.0)];
                let b = [e.f(11).unwrap_or(0.0), e.f(21).unwrap_or(0.0)];
                out.push(Ent { layer, shape: Shape::Lines { pts: vec![a, b], closed: false } });
            }
            "LWPOLYLINE" => {
                let mut verts: Vec<(P, f64)> = Vec::new();
                for &(c, v) in &e.g {
                    let x: f64 = v.trim().parse().unwrap_or(0.0);
                    match c {
                        10 => verts.push(([x, 0.0], 0.0)),
                        20 => {
                            if let Some(l) = verts.last_mut() {
                                l.0[1] = x;
                            }
                        }
                        42 => {
                            if let Some(l) = verts.last_mut() {
                                l.1 = x;
                            }
                        }
                        _ => {}
                    }
                }
                let closed = e.i(70).unwrap_or(0) & 1 == 1;
                let mut pts = bulge_points(&verts, closed);
                if mirror {
                    mirror_x(&mut pts);
                }
                if pts.len() >= 2 {
                    out.push(Ent { layer, shape: Shape::Lines { pts, closed } });
                }
            }
            "POLYLINE" => {
                let flags = e.i(70).unwrap_or(0);
                let mut verts: Vec<(P, f64)> = Vec::new();
                while i < raw.len() && raw[i].kind == "VERTEX" {
                    let v = &raw[i];
                    let vf = v.i(70).unwrap_or(0);
                    if vf & 16 == 0 && vf & 128 == 0 {
                        verts.push(([v.f(10).unwrap_or(0.0), v.f(20).unwrap_or(0.0)], v.f(42).unwrap_or(0.0)));
                    }
                    i += 1;
                }
                if i < raw.len() && raw[i].kind == "SEQEND" {
                    i += 1;
                }
                if flags & (16 | 64) != 0 {
                    skipped += 1;
                    continue;
                }
                let closed = flags & 1 == 1;
                let mut pts = bulge_points(&verts, closed);
                if mirror && flags & 8 == 0 {
                    mirror_x(&mut pts);
                }
                if pts.len() >= 2 {
                    out.push(Ent { layer, shape: Shape::Lines { pts, closed } });
                }
            }
            "ARC" => {
                let c = [e.f(10).unwrap_or(0.0), e.f(20).unwrap_or(0.0)];
                let r = e.f(40).unwrap_or(0.0);
                let a0 = e.f(50).unwrap_or(0.0);
                let mut a1 = e.f(51).unwrap_or(360.0);
                while a1 <= a0 {
                    a1 += 360.0;
                }
                if r > 0.0 {
                    let mut pts = arc_points(c, r, a0.to_radians(), (a1 - a0).to_radians());
                    if mirror {
                        mirror_x(&mut pts);
                    }
                    out.push(Ent { layer, shape: Shape::Lines { pts, closed: false } });
                }
            }
            "ELLIPSE" => {
                let c = [e.f(10).unwrap_or(0.0), e.f(20).unwrap_or(0.0)];
                let maj = [e.f(11).unwrap_or(1.0), e.f(21).unwrap_or(0.0)];
                let ratio = e.f(40).unwrap_or(1.0);
                let t0 = e.f(41).unwrap_or(0.0);
                let mut t1 = e.f(42).unwrap_or(std::f64::consts::TAU);
                while t1 <= t0 {
                    t1 += std::f64::consts::TAU;
                }
                let minor = mul(perp(maj), ratio);
                let n = 36;
                let mut pts: Vec<P> = (0..=n)
                    .map(|k| {
                        let t = t0 + (t1 - t0) * k as f64 / n as f64;
                        add(c, add(mul(maj, t.cos()), mul(minor, t.sin())))
                    })
                    .collect();
                if mirror {
                    mirror_x(&mut pts);
                }
                out.push(Ent { layer, shape: Shape::Lines { pts, closed: false } });
            }
            "SPLINE" => {
                let mut fit: Vec<P> = Vec::new();
                let mut ctrl: Vec<P> = Vec::new();
                for &(c, v) in &e.g {
                    let x: f64 = v.trim().parse().unwrap_or(0.0);
                    match c {
                        10 => ctrl.push([x, 0.0]),
                        20 => {
                            if let Some(l) = ctrl.last_mut() {
                                l[1] = x;
                            }
                        }
                        11 => fit.push([x, 0.0]),
                        21 => {
                            if let Some(l) = fit.last_mut() {
                                l[1] = x;
                            }
                        }
                        _ => {}
                    }
                }
                let pts = if fit.len() >= 2 { fit } else { ctrl };
                if pts.len() >= 2 {
                    out.push(Ent { layer, shape: Shape::Lines { pts, closed: e.i(70).unwrap_or(0) & 1 == 1 } });
                }
            }
            "TEXT" | "MTEXT" | "ATTRIB" => {
                let mtext = e.kind == "MTEXT";
                let mut s = String::new();
                if mtext {
                    for &(c, v) in &e.g {
                        if c == 3 {
                            s.push_str(v);
                        }
                    }
                }
                s.push_str(e.s(1).unwrap_or(""));
                let text = clean_text(&s);
                if !text.is_empty() {
                    let mut at = text_center(e, &text, mtext);
                    if mirror && !mtext {
                        at[0] = -at[0];
                    }
                    out.push(Ent { layer, shape: Shape::Text { text, at } });
                }
            }
            "INSERT" => {
                let name = e.s(2).unwrap_or("").to_string();
                let at = [e.f(10).unwrap_or(0.0), e.f(20).unwrap_or(0.0)];
                let sx = e.f(41).unwrap_or(1.0);
                let sy = e.f(42).unwrap_or(sx);
                let rot = e.f(50).unwrap_or(0.0);
                let mut attribs = Vec::new();
                while i < raw.len() && raw[i].kind == "ATTRIB" {
                    let a = &raw[i];
                    let t = clean_text(a.s(1).unwrap_or(""));
                    let invisible = a.i(70).unwrap_or(0) & 1 == 1;
                    if !t.is_empty() && !invisible {
                        attribs.push((t.clone(), text_center(a, &t, false)));
                    }
                    i += 1;
                }
                if i < raw.len() && raw[i].kind == "SEQEND" {
                    i += 1;
                }
                out.push(Ent { layer, shape: Shape::Insert { name, at, sx, sy, rot, mirror, attribs } });
            }
            "SEQEND" | "VERTEX" | "ATTDEF" => {}
            "DIMENSION" | "HATCH" | "SOLID" | "POINT" | "VIEWPORT" | "CIRCLE" | "LEADER" | "MLEADER" | "MULTILEADER" | "3DFACE"
            | "WIPEOUT" | "IMAGE" | "XLINE" | "RAY" => {}
            _ => skipped += 1,
        }
    }
    (out, skipped)
}

fn upper(s: &str) -> String {
    s.to_uppercase()
}

fn is_tag(u: &str) -> bool {
    u.contains("TAG") || u.contains("SCHED") || u.contains("NUMBER") || u.contains("IDEN") || u.contains("ANNO") || u.contains("SYMB")
}

fn is_door(s: &str) -> bool {
    let u = upper(s);
    if is_tag(&u) {
        return false;
    }
    ["DOOR", "PORTE", "TUER", "T\u{dc}R", "PUERTA", "DEUR", "PORTA"].iter().any(|k| u.contains(k))
        || u == "DR"
        || u.starts_with("DR-")
        || u.starts_with("DR_")
        || (u.len() >= 2 && u.starts_with('D') && u[1..].chars().all(|c| c.is_ascii_digit()))
}

fn is_window(s: &str) -> bool {
    let u = upper(s);
    if is_tag(&u) {
        return false;
    }
    ["WINDOW", "GLAZ", "FENSTER", "FENETRE", "FEN\u{ca}TRE", "VENTANA", "WDW", "JANELA"].iter().any(|k| u.contains(k))
        || (u.contains("WIN") && !u.contains("WINE"))
        || (u.len() >= 2 && u.starts_with('W') && u[1..].chars().all(|c| c.is_ascii_digit()))
}

fn is_furn_layer(s: &str) -> bool {
    let u = upper(s);
    u.contains("FURN")
        || u.contains("EQPM")
        || u.contains("FIXT")
        || u.contains("MOBEL")
        || u.contains("MEUBLE")
        || u.contains("PLUMB")
        || u.contains("APPL")
}

fn is_wall_layer(s: &str) -> bool {
    let u = upper(s);
    (u.contains("WALL") || u.contains("MUR") || u.contains("WAND") || u.contains("PARED") || u.contains("MURO"))
        && !u.contains("PATT")
        && !u.contains("HATCH")
        && !u.contains("TEXT")
        && !u.contains("IDEN")
}

fn is_room_layer(s: &str) -> bool {
    let u = upper(s);
    (u.contains("ROOM") || u.contains("SPACE") || u.contains("AREA") || u.contains("ZONE") || u.contains("RAUM") || u.ends_with("-SPCE"))
        && !u.contains("TEXT")
        && !u.contains("IDEN")
        && !u.contains("TAG")
}

fn is_excluded_layer(s: &str) -> bool {
    let u = upper(s);
    [
        "DIM",
        "TEXT",
        "ANNO",
        "HATCH",
        "PATT",
        "FURN",
        "GRID",
        "TITLE",
        "BORDER",
        "DEFPOINTS",
        "FIXT",
        "PLUMB",
        "EQPM",
        "EQUIP",
        "ELEC",
        "LIGHT",
        "CEIL",
        "VIEWPORT",
        "NOTE",
        "SYMB",
        "TAG",
        "IDEN",
        "STAIR",
        "NORTH",
        "LOGO",
        "FRAME",
        "SITE",
        "LAND",
        "TREE",
        "PLANT",
        "ROOF",
        "XREF",
        "DOOR",
        "WIN",
        "GLAZ",
        "CASE",
        "CABINET",
        "APPL",
        "MOBEL",
        "ARROW",
        "LEGEND",
    ]
    .iter()
    .any(|k| u.contains(k))
}

/// Everything flattened into drawing (WCS) coordinates.
#[derive(Default)]
struct Flat {
    lines: Vec<(String, Vec<P>, bool)>,
    texts: Vec<(String, P)>,
    symbols: Vec<Symbol>,
    furniture: Vec<RawFurniture>,
    missing_blocks: usize,
    deep: bool,
}

fn insert_affine(at: P, sx: f64, sy: f64, rot_deg: f64, base: P, mirror: bool) -> Affine {
    let local = Affine::translate(at[0], at[1])
        .then_apply(&Affine::rotate(rot_deg.to_radians()))
        .then_apply(&Affine::scale(sx, sy))
        .then_apply(&Affine::translate(-base[0], -base[1]));
    if mirror {
        Affine::scale(-1.0, 1.0).then_apply(&local)
    } else {
        local
    }
}

fn collect_points(blocks: &HashMap<String, Block>, ents: &[Ent], t: &Affine, depth: usize, out: &mut Vec<P>) {
    if depth > 8 {
        return;
    }
    for e in ents {
        match &e.shape {
            Shape::Lines { pts, .. } => out.extend(pts.iter().map(|p| t.apply(*p))),
            Shape::Insert { name, at, sx, sy, rot, mirror, .. } => {
                if let Some(b) = blocks.get(&name.to_uppercase()) {
                    let t2 = t.then_apply(&insert_affine(*at, *sx, *sy, *rot, b.base, *mirror));
                    collect_points(blocks, &b.ents, &t2, depth + 1, out);
                }
            }
            Shape::Text { .. } => {}
        }
    }
}

fn flatten(blocks: &HashMap<String, Block>, ents: &[Ent], t: &Affine, parent_layer: Option<&str>, depth: usize, f: &mut Flat) {
    if depth > 8 {
        f.deep = true;
        return;
    }
    for e in ents {
        let layer: &str = if e.layer == "0" { parent_layer.unwrap_or("0") } else { &e.layer };
        match &e.shape {
            Shape::Lines { pts, closed } => f.lines.push((layer.to_string(), pts.iter().map(|p| t.apply(*p)).collect(), *closed)),
            Shape::Text { text, at } => f.texts.push((text.clone(), t.apply(*at))),
            Shape::Insert { name, at, sx, sy, rot, mirror, attribs } => {
                for (s, p) in attribs {
                    f.texts.push((s.clone(), t.apply(*p)));
                }
                let Some(b) = blocks.get(&name.to_uppercase()) else {
                    f.missing_blocks += 1;
                    continue;
                };
                let t2 = t.then_apply(&insert_affine(*at, *sx, *sy, *rot, b.base, *mirror));
                let kind = if is_door(name) {
                    Some(OpeningKind::Door)
                } else if names::furniture_category(name).is_some() {
                    None
                } else if is_window(name) {
                    Some(OpeningKind::Window)
                } else if name.starts_with('*') || name.to_uppercase().starts_with("A$") {
                    if is_door(layer) {
                        Some(OpeningKind::Door)
                    } else if is_window(layer) {
                        Some(OpeningKind::Window)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let named_kind = kind.or_else(|| {
                    if is_door(layer) && names::furniture_category(name).is_none() {
                        Some(OpeningKind::Door)
                    } else if is_window(layer) && names::furniture_category(name).is_none() {
                        Some(OpeningKind::Window)
                    } else {
                        None
                    }
                });
                if let Some(k) = named_kind {
                    let mut pts = Vec::new();
                    collect_points(blocks, &b.ents, &t2, depth + 1, &mut pts);
                    if !pts.is_empty() {
                        f.symbols.push(Symbol { kind: k, pts, dir: Some(norm(t2.apply_vec([1.0, 0.0]))) });
                    }
                    continue;
                }
                let furn = names::furniture_category(name).or_else(|| is_furn_layer(layer).then_some(("furniture", 2.5)));
                if let Some((cat, h)) = furn {
                    let mut local = Vec::new();
                    collect_points(blocks, &b.ents, &Affine::translate(-b.base[0], -b.base[1]), depth + 1, &mut local);
                    if let Some(bb) = bbox(&local) {
                        let lc = [(bb[0] + bb[2]) * 0.5 + b.base[0], (bb[1] + bb[3]) * 0.5 + b.base[1]];
                        let center = t2.apply(lc);
                        let xa = t2.apply_vec([1.0, 0.0]);
                        let ya = t2.apply_vec([0.0, 1.0]);
                        let w = (bb[2] - bb[0]) * len(xa);
                        let d = (bb[3] - bb[1]) * len(ya);
                        let yaw = xa[1].atan2(xa[0]).to_degrees();
                        f.furniture.push(RawFurniture { category: cat.to_string(), center, size: [w, h, d], yaw_deg: yaw });
                    }
                    continue;
                }
                flatten(blocks, &b.ents, &t2, Some(layer), depth + 1, f);
            }
        }
    }
}

struct UnitChoice {
    scale: f64,
    note: String,
    warning: Option<String>,
}

const UNITS: &[(&str, f64)] =
    &[("inches", 1.0 / 12.0), ("feet", 1.0), ("millimetres", 1.0 / 304.8), ("centimetres", 1.0 / 30.48), ("metres", 3.280_84)];

fn insunits(code: i64) -> Option<(&'static str, f64)> {
    Some(match code {
        1 => ("inches", 1.0 / 12.0),
        2 => ("feet", 1.0),
        4 => ("millimetres", 1.0 / 304.8),
        5 => ("centimetres", 1.0 / 30.48),
        6 => ("metres", 3.280_84),
        10 => ("yards", 3.0),
        14 => ("decimetres", 1.0 / 3.048),
        21 => ("US survey feet", 1200.0 / 3937.0),
        _ => return None,
    })
}

/// Scores candidate units from drawing size, typical wall thickness, door widths and text.
fn guess_units(
    extent: f64,
    thick: Option<f64>,
    door: Option<f64>,
    imperial_text: bool,
    measurement: Option<i64>,
) -> (&'static str, f64, String) {
    let mut best = ("feet", 1.0, f64::MIN, String::new());
    for &(name, s) in UNITS {
        let e = extent * s;
        let mut score = -(e / 45.0).ln().abs();
        if !(12.0..=400.0).contains(&e) {
            score -= 3.0;
        }
        let mut why = vec![format!("plan {:.0} ft across", e)];
        if let Some(t) = thick {
            if (0.25..=0.85).contains(&(t * s)) {
                score += 1.5;
                why.push(format!("walls {:.1} in thick", t * s * 12.0));
            }
        }
        if let Some(d) = door {
            if (2.0..=4.0).contains(&(d * s)) {
                score += 1.5;
                why.push(format!("doors {:.1} ft wide", d * s));
            }
        }
        let imperial = matches!(name, "inches" | "feet");
        if imperial_text && imperial {
            score += 1.0;
        }
        match measurement {
            Some(0) if imperial => score += 0.7,
            Some(1) if !imperial => score += 0.7,
            _ => {}
        }
        if score > best.2 {
            best = (name, s, score, why.join(", "));
        }
    }
    (best.0, best.1, best.3)
}

/// Parses DXF bytes.
pub fn import(bytes: &[u8]) -> Result<FloorPlan, ImportError> {
    let text = decode_text(bytes);
    let pairs = read_pairs(&text);
    if pairs.v.is_empty() {
        return Err(ImportError::Malformed { format: "DXF", detail: "the file contains no DXF group codes".into() });
    }
    if pairs.bad > 20 && pairs.bad * 4 > pairs.v.len() {
        return Err(ImportError::Malformed {
            format: "DXF",
            detail: format!("{} lines could not be read as DXF group codes. The file may be damaged or not an ASCII DXF", pairs.bad),
        });
    }
    let mut warnings = Vec::new();
    let mut header: HashMap<String, Vec<(i32, &str)>> = HashMap::new();
    let mut blocks_raw: Vec<(String, P, Vec<RawEnt>)> = Vec::new();
    let mut ents_raw: Vec<RawEnt> = Vec::new();
    let mut section = String::new();
    let mut eof = false;
    let v = &pairs.v;
    let mut i = 0;
    let mut in_block: Option<(String, P, Vec<RawEnt>)> = None;
    let mut saw_entities = false;
    while i < v.len() {
        let (c, val) = v[i];
        if c == 0 && val == "EOF" {
            eof = true;
            break;
        }
        if c == 0 && val == "SECTION" {
            section = v.get(i + 1).filter(|p| p.0 == 2).map(|p| p.1.to_uppercase()).unwrap_or_default();
            if section == "ENTITIES" {
                saw_entities = true;
            }
            i += 2;
            continue;
        }
        if c == 0 && val == "ENDSEC" {
            section.clear();
            i += 1;
            continue;
        }
        match section.as_str() {
            "HEADER" => {
                if c == 9 {
                    let name = val.to_uppercase();
                    let mut vals = Vec::new();
                    i += 1;
                    while i < v.len() && v[i].0 != 9 && v[i].0 != 0 {
                        vals.push(v[i]);
                        i += 1;
                    }
                    header.insert(name, vals);
                    continue;
                }
                i += 1;
            }
            "BLOCKS" | "ENTITIES" | "" => {
                if c != 0 {
                    i += 1;
                    continue;
                }
                // Gather one entity record.
                let kind = val;
                let mut g = Vec::new();
                let mut j = i + 1;
                while j < v.len() && v[j].0 != 0 {
                    g.push(v[j]);
                    j += 1;
                }
                i = j;
                let rec = RawEnt { kind, g };
                if section == "BLOCKS" {
                    match kind {
                        "BLOCK" => {
                            let name = rec.s(2).unwrap_or("").to_uppercase();
                            let base = [rec.f(10).unwrap_or(0.0), rec.f(20).unwrap_or(0.0)];
                            in_block = Some((name, base, Vec::new()));
                        }
                        "ENDBLK" => {
                            if let Some(b) = in_block.take() {
                                blocks_raw.push(b);
                            }
                        }
                        _ => {
                            if let Some(b) = in_block.as_mut() {
                                b.2.push(rec);
                            }
                        }
                    }
                } else if section == "ENTITIES" || (section.is_empty() && !matches!(kind, "SECTION" | "ENDSEC" | "TABLE" | "ENDTAB")) {
                    if section.is_empty() {
                        saw_entities = true;
                    }
                    ents_raw.push(rec);
                }
            }
            _ => i += 1,
        }
    }
    if let Some(b) = in_block.take() {
        blocks_raw.push(b);
    }
    if !eof {
        warnings.push("The DXF file ends early (no EOF marker), so it may be truncated. Everything readable was imported.".to_string());
    }
    if pairs.bad > 0 {
        warnings.push(format!("{} unreadable line(s) in the DXF were skipped.", pairs.bad));
    }
    if !saw_entities && ents_raw.is_empty() {
        return Err(ImportError::NoGeometry {
            format: "DXF",
            detail: "the file has no ENTITIES section, so there is nothing drawn in it".into(),
        });
    }

    let mut skipped = 0;
    let mut blocks: HashMap<String, Block> = HashMap::new();
    for (name, base, rs) in &blocks_raw {
        let (ents, s) = parse_entities(rs);
        skipped += s;
        blocks.insert(name.clone(), Block { base: *base, ents });
    }
    let (ents, s) = parse_entities(&ents_raw);
    skipped += s;
    if skipped > 0 {
        warnings.push(format!("{skipped} unsupported DXF entities (such as 3D meshes or proxy objects) were ignored."));
    }
    let mut flat = Flat::default();
    flatten(&blocks, &ents, &Affine::IDENTITY, None, 0, &mut flat);
    if flat.missing_blocks > 0 {
        warnings.push(format!("{} block reference(s) point to blocks that are not defined in the file.", flat.missing_blocks));
    }
    if flat.deep {
        warnings.push("Blocks nested more than 8 deep were not expanded.".into());
    }

    // Classify lines.
    let any_wall_layer =
        flat.lines.iter().filter(|l| is_wall_layer(&l.0)).map(|l| l.1.len().saturating_sub(1) + l.2 as usize).sum::<usize>() >= 4;
    let mut wall_segs: Vec<Seg> = Vec::new();
    let mut room_polys: Vec<Vec<P>> = Vec::new();
    let mut loose: Vec<(OpeningKind, Vec<P>)> = Vec::new();
    let mut used_layers: Vec<String> = Vec::new();
    for (layer, pts, closed) in &flat.lines {
        if is_room_layer(layer) && *closed && pts.len() >= 3 {
            room_polys.push(pts.clone());
            continue;
        }
        if is_door(layer) && !is_wall_layer(layer) {
            loose.push((OpeningKind::Door, pts.clone()));
            continue;
        }
        if is_window(layer) && !is_wall_layer(layer) {
            loose.push((OpeningKind::Window, pts.clone()));
            continue;
        }
        let take = if any_wall_layer { is_wall_layer(layer) } else { !is_excluded_layer(layer) && !is_room_layer(layer) };
        if !take {
            continue;
        }
        if !used_layers.contains(layer) {
            used_layers.push(layer.clone());
        }
        for w in pts.windows(2) {
            wall_segs.push((w[0], w[1]));
        }
        if *closed && pts.len() > 2 {
            wall_segs.push((*pts.last().unwrap(), pts[0]));
        }
    }
    wall_segs.retain(|s| dist(s.0, s.1) > 1e-9 && s.0[0].is_finite() && s.1[0].is_finite());
    if !any_wall_layer && !wall_segs.is_empty() {
        used_layers.sort();
        let shown: Vec<&str> = used_layers.iter().take(6).map(|s| s.as_str()).collect();
        warnings.push(format!(
            "No wall layer (such as A-WALL) was found, so lines on {} layer(s) ({}{}) were treated as walls.",
            used_layers.len(),
            shown.join(", "),
            if used_layers.len() > 6 { ", ..." } else { "" }
        ));
    }
    // Group loose door/window geometry by touching bounding boxes.
    let mut groups: Vec<(OpeningKind, Vec<P>, [f64; 4])> = Vec::new();
    for (k, pts) in loose {
        let Some(bb) = bbox(&pts) else { continue };
        let mut merged = (k, pts, bb);
        loop {
            let pad = 1e-6 * (1.0 + merged.2[2].abs() + merged.2[3].abs());
            let hit = groups.iter().position(|g| {
                g.0 == merged.0
                    && g.2[0] <= merged.2[2] + pad
                    && merged.2[0] <= g.2[2] + pad
                    && g.2[1] <= merged.2[3] + pad
                    && merged.2[1] <= g.2[3] + pad
            });
            match hit {
                Some(h) => {
                    let g = groups.swap_remove(h);
                    merged.1.extend(g.1);
                    merged.2 = [merged.2[0].min(g.2[0]), merged.2[1].min(g.2[1]), merged.2[2].max(g.2[2]), merged.2[3].max(g.2[3])];
                }
                None => break,
            }
        }
        groups.push(merged);
    }
    for (k, pts, _) in groups {
        flat.symbols.push(Symbol { kind: k, pts, dir: None });
    }

    // Units.
    let all_pts: Vec<P> = wall_segs.iter().flat_map(|s| [s.0, s.1]).chain(room_polys.iter().flatten().copied()).collect();
    let extent_pts = if all_pts.is_empty() { flat.lines.iter().flat_map(|l| l.1.iter().copied()).collect() } else { all_pts };
    let extent = robust_extent(&extent_pts).map(|e| e[0].max(e[1])).unwrap_or(0.0);
    let hdr_i = |name: &str| header.get(name).and_then(|vs| vs.iter().find(|x| x.0 == 70).and_then(|x| x.1.trim().parse::<i64>().ok()));
    let ins = hdr_i("$INSUNITS");
    let measurement = hdr_i("$MEASUREMENT");
    let uc: UnitChoice = {
        let thick = median(&arrange::nearest_parallel_distances(&wall_segs, 400));
        let door_w = median(
            &flat
                .symbols
                .iter()
                .filter(|s| s.kind == OpeningKind::Door)
                .filter_map(|s| bbox(&s.pts).map(|b| (b[2] - b[0]).max(b[3] - b[1])))
                .collect::<Vec<_>>(),
        );
        let imperial_text = flat.texts.iter().any(|t| names::parse_dims_ft(&t.0).is_some() && t.0.contains('\''));
        let declared = ins.and_then(insunits);
        match declared {
            Some((name, s)) if (8.0..=1500.0).contains(&(extent * s)) || extent == 0.0 => {
                UnitChoice { scale: s, note: format!("DXF $INSUNITS={name}"), warning: None }
            }
            Some((name, s)) => {
                let (gname, gs, why) = guess_units(extent, thick, door_w, imperial_text, measurement);
                UnitChoice {
                    scale: gs,
                    note: format!("DXF $INSUNITS={name} overridden, read as {gname} ({why})"),
                    warning: Some(format!(
                        "The DXF says its units are {name}, but that would make the plan {:.1} ft across. It was read as {gname} instead ({why}). Check one known room size.",
                        extent * s
                    )),
                }
            }
            None => {
                let (gname, gs, why) = guess_units(extent, thick, door_w, imperial_text, measurement);
                let what = match ins {
                    Some(0) | None => "has no drawing units ($INSUNITS missing or unitless)".to_string(),
                    Some(c) => format!("uses unusual units (code {c})"),
                };
                UnitChoice {
                    scale: gs,
                    note: format!("DXF units guessed as {gname} ({why})"),
                    warning: Some(format!("The DXF {what}, so units were guessed as {gname} from {why}. Check one known room size.")),
                }
            }
        }
    };
    if let Some(w) = uc.warning {
        warnings.push(w);
    }
    let s = uc.scale;
    let tf = |p: P| -> P { [p[0] * s, -p[1] * s] };

    let mut level = RawLevel { name: "Level 1".into(), ..Default::default() };
    level.face_lines = wall_segs.iter().map(|&(a, b)| (tf(a), tf(b))).collect();
    for poly in room_polys {
        let p: Vec<P> = poly.iter().map(|q| tf(*q)).collect();
        if area(&p) >= 15.0 {
            level.rooms.push(RawRoom { name: None, poly: p, height: None });
        }
    }
    level.labels = flat.texts.iter().map(|(t, p)| Label { text: t.clone(), at: tf(*p) }).collect();
    level.symbols = flat
        .symbols
        .iter()
        .map(|sy| Symbol { kind: sy.kind, pts: sy.pts.iter().map(|q| tf(*q)).collect(), dir: sy.dir.map(|d| [d[0], -d[1]]) })
        .collect();
    level.furniture = flat
        .furniture
        .iter()
        .map(|f| RawFurniture {
            category: f.category.clone(),
            center: tf(f.center),
            size: [f.size[0] * s, f.size[1], f.size[2] * s],
            yaw_deg: -f.yaw_deg,
        })
        .collect();
    if level.is_empty() && level.labels.is_empty() {
        return Err(ImportError::NoGeometry { format: "DXF", detail: "no lines, polylines or blocks were found in the drawing".into() });
    }
    let raw = RawPlan { source: "dxf".into(), units_note: uc.note, warnings, levels: vec![level] };
    let plan = build::build(raw, &BuildOpts::default());
    if build::plan_is_empty(&plan) {
        return Err(ImportError::NoGeometry { format: "DXF", detail: "the drawing has text but no walls or rooms".into() });
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mtext_cleanup() {
        assert_eq!(clean_text("{\\fArial|b1;KITCHEN}\\P12'-6\" x 10'"), "KITCHEN\n12'-6\" x 10'");
        assert_eq!(clean_text("BED\\~2"), "BED 2");
        assert_eq!(clean_text("A\\S1/2;"), "A1/2");
    }

    #[test]
    fn bulge_semicircle() {
        let pts = bulge_points(&[([0.0, 0.0], 1.0), ([2.0, 0.0], 0.0)], false);
        // CCW semicircle from (0,0) to (2,0) passes below the chord (y < 0).
        assert!(pts.iter().any(|p| p[1] < -0.9));
    }
}
