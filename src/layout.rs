//! Room layout: where every movable entity is, and the rules for moving it.
//!
//! Each entity has a placement (pivot position + yaw).  Floor-mounted things
//! rest on the floor or on a support surface (desk top, fridge, shelf, bed);
//! whatever rests on an entity rides along when it moves.  Wall-mounted
//! things slide along their wall, the pendant along the ceiling.  Every move
//! is clamped to the room and snapshot for undo.

use std::collections::BTreeMap;

use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::gpu::{AoBox, Outline};
use crate::scene_meta::{room, Mount, Placement, SceneMeta};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct SavedPlacement {
    pub pos: [f32; 3],
    #[serde(default)]
    pub yaw: f32,
}

/// Footprint of an entity on the plane it stands on (or hangs from).
#[derive(Clone, Copy, Debug)]
pub struct Footprint {
    /// Centre in plane coordinates (floor: x,z · left wall: z,y · back wall: x,y).
    pub center: Vec2,
    pub half: Vec2,
    pub yaw: f32,
    /// World coordinate of the plane (floor: base y · left wall: x · back wall: z).
    pub plane: f32,
    pub axis: u8,
}

pub struct Layout {
    pub meta: SceneMeta,
    pub placements: Vec<Placement>,
    undo: Vec<Vec<Placement>>,
    redo: Vec<Vec<Placement>>,
}

const UNDO_LIMIT: usize = 64;

impl Layout {
    pub fn new(meta: SceneMeta) -> Self {
        let placements = meta.entities.iter().map(home).collect();
        Self { meta, placements, undo: Vec::new(), redo: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.placements.len()
    }

    /// Replaces the entity set (a rebuilt home), keeping placements of
    /// entities that still exist and the undo history where it still applies.
    pub fn rebuild(&mut self, meta: SceneMeta) {
        let old: std::collections::HashMap<String, Placement> =
            self.meta.entities.iter().zip(self.placements.iter()).map(|(e, p)| (e.name.clone(), *p)).collect();
        let old_home: std::collections::HashMap<String, Placement> = self.meta.entities.iter().map(|e| (e.name.clone(), home(e))).collect();
        self.placements = meta
            .entities
            .iter()
            .map(|e| match (old.get(&e.name), old_home.get(&e.name)) {
                // keep a user move only if the authored home did not change
                (Some(p), Some(h)) if *h == home(e) => *p,
                _ => home(e),
            })
            .collect();
        if meta.entities.len() != self.meta.entities.len() {
            self.undo.clear();
            self.redo.clear();
        }
        self.meta = meta;
    }

    pub fn home(&self, i: usize) -> Placement {
        home(&self.meta.entities[i])
    }

    pub fn is_home(&self, i: usize) -> bool {
        let h = self.home(i);
        let p = self.placements[i];
        (p.pos - h.pos).length() < 1e-3 && (p.yaw - h.yaw).abs() < 1e-3
    }

    // ---- persistence --------------------------------------------------------

    pub fn load(&mut self, saved: &BTreeMap<String, SavedPlacement>) {
        for (i, e) in self.meta.entities.iter().enumerate() {
            if let Some(s) = saved.get(&e.name) {
                let p = Placement { pos: Vec3::from_array(s.pos), yaw: if e.mount.rotates() { s.yaw } else { 0.0 } };
                if p.pos.is_finite() && p.yaw.is_finite() {
                    self.placements[i] = p;
                }
            }
        }
        for i in 0..self.len() {
            self.placements[i] = self.clamp(i, self.placements[i]);
        }
    }

    /// Only entities that moved are written, so a fresh Blender build can move
    /// the defaults without fighting stale saved positions.
    pub fn save(&self) -> BTreeMap<String, SavedPlacement> {
        let mut out = BTreeMap::new();
        for (i, e) in self.meta.entities.iter().enumerate() {
            if !self.is_home(i) {
                let p = self.placements[i];
                out.insert(e.name.clone(), SavedPlacement { pos: [round3(p.pos.x), round3(p.pos.y), round3(p.pos.z)], yaw: round3(p.yaw) });
            }
        }
        out
    }

    /// Converts the pre-1.0 `positions` map (light x/z only) into placements.
    pub fn migrate_legacy(&mut self, legacy: &std::collections::HashMap<String, [f32; 2]>) {
        for (name, [x, z]) in legacy {
            let Some(i) = self.meta.index(name) else { continue };
            let e = &self.meta.entities[i];
            let Some(light) = e.light.map(|l| e.pivot + l) else { continue };
            let delta = Vec3::new(x - light.x, 0.0, z - light.z);
            let mut p = self.placements[i];
            p.pos += delta;
            self.placements[i] = self.clamp(i, p);
        }
    }

    // ---- undo -------------------------------------------------------------

    pub fn snapshot(&self) -> Vec<Placement> {
        self.placements.clone()
    }

    /// Records the state *before* a change so it can be undone.
    pub fn commit(&mut self, before: Vec<Placement>) {
        if before == self.placements {
            return;
        }
        self.undo.push(before);
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some(prev) => {
                self.redo.push(std::mem::replace(&mut self.placements, prev));
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        match self.redo.pop() {
            Some(next) => {
                self.undo.push(std::mem::replace(&mut self.placements, next));
                true
            }
            None => false,
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn reset_all(&mut self) {
        let before = self.snapshot();
        for i in 0..self.len() {
            self.placements[i] = self.home(i);
        }
        self.commit(before);
    }

    /// Resets one entity (and whatever rides on it) to its authored place.
    pub fn reset(&mut self, i: usize) {
        let before = self.snapshot();
        let target = self.home(i);
        self.set_carrying(i, target);
        self.commit(before);
    }

    // ---- geometry -----------------------------------------------------------

    pub fn local_bounds(&self, i: usize) -> (Vec3, Vec3) {
        let e = &self.meta.entities[i];
        (e.local_min(), e.local_max())
    }

    /// World AABB of an entity (rotation-aware).
    pub fn world_bounds(&self, i: usize) -> (Vec3, Vec3) {
        let (mn, mx) = self.local_bounds(i);
        let p = self.placements[i];
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for k in 0..8 {
            let c =
                Vec3::new(if k & 1 == 0 { mn.x } else { mx.x }, if k & 2 == 0 { mn.y } else { mx.y }, if k & 4 == 0 { mn.z } else { mx.z });
            let w = p.apply(c);
            lo = lo.min(w);
            hi = hi.max(w);
        }
        (lo, hi)
    }

    pub fn center(&self, i: usize) -> Vec3 {
        let (lo, hi) = self.world_bounds(i);
        (lo + hi) * 0.5
    }

    pub fn footprint(&self, i: usize) -> Footprint {
        let e = &self.meta.entities[i];
        let (mn, mx) = self.local_bounds(i);
        let p = self.placements[i];
        let local_c = (mn + mx) * 0.5;
        let half = (mx - mn) * 0.5;
        match e.mount {
            Mount::Floor | Mount::Ceiling => {
                let c = p.apply(local_c);
                Footprint {
                    center: Vec2::new(c.x, c.z),
                    half: Vec2::new(half.x, half.z),
                    yaw: p.yaw,
                    plane: if e.mount == Mount::Ceiling { 0.0 } else { p.pos.y + mn.y.max(0.0) },
                    axis: 0,
                }
            }
            Mount::WallX | Mount::WallZ => {
                let (lo, hi) = self.world_bounds(i);
                let c = (lo + hi) * 0.5;
                let hw = (hi - lo) * 0.5;
                let _ = (local_c, half);
                if e.mount == Mount::WallX {
                    Footprint {
                        center: Vec2::new(c.z, c.y),
                        half: Vec2::new(hw.z, hw.y),
                        yaw: 0.0,
                        plane: if p.pos.x > room().x * 0.5 { room().x } else { 0.0 },
                        axis: 1,
                    }
                } else {
                    Footprint {
                        center: Vec2::new(c.x, c.y),
                        half: Vec2::new(hw.x, hw.y),
                        yaw: 0.0,
                        plane: if p.pos.z > room().z * 0.5 { room().z } else { 0.0 },
                        axis: 2,
                    }
                }
            }
        }
    }

    pub fn outline(&self, i: usize) -> Outline {
        let f = self.footprint(i);
        Outline { rect: [f.center.x, f.center.y, f.half.x, f.half.y], info: [f.yaw.cos(), f.yaw.sin(), f.plane, f.axis as f32] }
    }

    /// Rotation ring for floor entities: (radius, yaw).
    pub fn ring(&self, i: usize) -> Option<(f32, f32)> {
        let e = &self.meta.entities[i];
        if e.mount != Mount::Floor {
            return None;
        }
        let f = self.footprint(i);
        Some((f.half.max_element() + 0.45, f.yaw))
    }

    pub fn knob(&self, i: usize) -> Option<Vec3> {
        let (r, yaw) = self.ring(i)?;
        let f = self.footprint(i);
        Some(Vec3::new(f.center.x + yaw.sin() * r, f.plane, f.center.y + yaw.cos() * r))
    }

    /// Contact-occlusion boxes for the renderer.
    pub fn ao_boxes(&self) -> Vec<AoBox> {
        let mut out = Vec::new();
        for (i, e) in self.meta.entities.iter().enumerate() {
            if e.mount != Mount::Floor {
                continue;
            }
            let strength = match e.kind.split('.').next().unwrap_or("") {
                "bed" | "fridge" | "sofa" | "armchair" | "wardrobe" | "dresser" | "counter" => 0.85,
                "pc" | "nightstand" => 0.7,
                "vase" | "box" | "speaker" => 0.6,
                "shelf" | "plant" | "monitor" | "smart_display" | "tv" => 0.5,
                "desk" | "table" => 0.45,
                "chair" | "lamp" => 0.4,
                _ => 0.0,
            };
            if strength <= 0.0 {
                continue;
            }
            let f = self.footprint(i);
            let (mn, mx) = self.local_bounds(i);
            let y = self.placements[i].pos.y;
            out.push(AoBox {
                a: [f.center.x, f.center.y, f.half.x, f.half.y],
                b: [f.yaw.cos(), f.yaw.sin(), y + mn.y.max(0.0), y + mx.y],
                c: [strength, i as f32, 0.0, 0.0],
            });
        }
        out
    }

    /// World position of the entity's Hue light and the axis strips spread on.
    pub fn light(&self, i: usize) -> Option<(Vec3, Vec3)> {
        let e = &self.meta.entities[i];
        let local = e.light_local()?;
        let p = self.placements[i];
        let axis = if e.kind == "light.bias" { Vec3::Z } else { Vec3::X };
        Some((p.apply(local), p.rotate(axis)))
    }

    fn contains(&self, i: usize, x: f32, z: f32, margin: f32) -> bool {
        let f = self.footprint(i);
        let rel = Vec2::new(x, z) - f.center;
        let (s, c) = f.yaw.sin_cos();
        let local = Vec2::new(rel.x * c - rel.y * s, rel.x * s + rel.y * c);
        local.x.abs() <= f.half.x + margin && local.y.abs() <= f.half.y + margin
    }

    /// Entities that move with `i`: its wall-mounted children (TV bias light)
    /// and anything floor-mounted resting on its surface, recursively.
    pub fn carried(&self, i: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = vec![i];
        while let Some(parent) = stack.pop() {
            let pe = &self.meta.entities[parent];
            let top = pe.surface_local().map(|s| self.placements[parent].pos.y + s);
            for (j, e) in self.meta.entities.iter().enumerate() {
                if j == i || out.contains(&j) {
                    continue;
                }
                let rides = match e.mount {
                    Mount::Floor => top.is_some_and(|t| {
                        let pj = self.placements[j].pos;
                        (pj.y - t).abs() < 0.05 && self.contains(parent, pj.x, pj.z, 0.05)
                    }),
                    _ => e.parent == Some(parent),
                };
                if rides {
                    out.push(j);
                    stack.push(j);
                }
            }
        }
        out
    }

    /// Height something at (x, z) would rest at: the highest support surface
    /// under that point, else the floor.
    pub fn support_height(&self, moving: &[usize], x: f32, z: f32) -> f32 {
        let mut best = 0.0f32;
        for (j, e) in self.meta.entities.iter().enumerate() {
            if moving.contains(&j) {
                continue;
            }
            if let Some(s) = e.surface_local() {
                if self.contains(j, x, z, 0.0) {
                    best = best.max(self.placements[j].pos.y + s);
                }
            }
        }
        best
    }

    /// Keeps a placement inside the room for this entity's footprint.
    pub fn clamp(&self, i: usize, mut p: Placement) -> Placement {
        let e = &self.meta.entities[i];
        let (mn, mx) = self.local_bounds(i);
        let probe = Placement { pos: Vec3::ZERO, yaw: p.yaw };
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for k in 0..8 {
            let c =
                Vec3::new(if k & 1 == 0 { mn.x } else { mx.x }, if k & 2 == 0 { mn.y } else { mx.y }, if k & 4 == 0 { mn.z } else { mx.z });
            let w = probe.apply(c);
            lo = lo.min(w);
            hi = hi.max(w);
        }
        let fit = |v: f32, lo: f32, hi: f32, size: f32| {
            if hi - lo >= size {
                size * 0.5 - (lo + hi) * 0.5
            } else {
                v.clamp(-lo, size - hi)
            }
        };
        match e.mount {
            Mount::Floor | Mount::Ceiling => {
                p.pos.x = fit(p.pos.x, lo.x, hi.x, room().x);
                p.pos.z = fit(p.pos.z, lo.z, hi.z, room().z);
                if e.mount == Mount::Floor {
                    // Never below the floor; never through the ceiling.
                    p.pos.y = p.pos.y.max(-lo.y.min(0.0)).min(room().y - hi.y);
                } else {
                    // Hanging fixtures follow arched or sloped ceilings.
                    p.pos.y = crate::scene_meta::ceiling_at(p.pos.z) + 0.01;
                }
            }
            Mount::WallX => {
                p.pos.z = fit(p.pos.z, lo.z, hi.z, room().z);
                p.pos.y = fit(p.pos.y, lo.y, hi.y, room().y);
                p.pos.x = home(e).pos.x;
                p.yaw = home(e).yaw;
            }
            Mount::WallZ => {
                p.pos.x = fit(p.pos.x, lo.x, hi.x, room().x);
                p.pos.y = fit(p.pos.y, lo.y, hi.y, room().y);
                p.pos.z = home(e).pos.z;
                p.yaw = home(e).yaw;
            }
        }
        p
    }

    /// Moves `i` to `target` and carries everything riding on it, preserving
    /// their offsets (rotated with any yaw change).  Returns the moved set.
    pub fn set_carrying(&mut self, i: usize, target: Placement) -> Vec<usize> {
        let riders = self.carried(i);
        let from = self.placements[i];
        let target = self.clamp(i, target);
        let dyaw = target.yaw - from.yaw;
        let rot = glam::Quat::from_rotation_y(dyaw);
        for &j in &riders {
            let pj = self.placements[j];
            let rel = rot * (pj.pos - from.pos);
            let mut np =
                Placement { pos: target.pos + rel, yaw: if self.meta.entities[j].mount.rotates() { pj.yaw + dyaw } else { pj.yaw } };
            np = self.clamp(j, np);
            self.placements[j] = np;
        }
        self.placements[i] = target;
        let mut moved = riders;
        moved.push(i);
        moved
    }

    /// Drag step for a floor/ceiling entity: new pivot x/z from the cursor,
    /// resting height from whatever is underneath.
    pub fn drag_floor(&mut self, i: usize, x: f32, z: f32, snap: bool) {
        let mut p = self.placements[i];
        let (x, z) = if snap { (snap_to(x, 0.25), snap_to(z, 0.25)) } else { (x, z) };
        p.pos.x = x;
        p.pos.z = z;
        if self.meta.entities[i].mount == Mount::Floor {
            p.pos.y = if self.can_stack(i) {
                let mut moving = self.carried(i);
                moving.push(i);
                self.support_height(&moving, x, z)
            } else {
                self.home(i).pos.y
            };
        }
        self.set_carrying(i, p);
    }

    /// Small things (and anything authored on a surface) can be set down on
    /// desks, shelves and the fridge; furniture stays on the floor.
    pub fn can_stack(&self, i: usize) -> bool {
        let e = &self.meta.entities[i];
        let size = e.max - e.min;
        // Monitors ride on their desk however wide the array is.
        e.parent.is_some() || (size.y <= 2.0 && size.x * size.z <= 4.0) || matches!(e.kind.as_str(), "monitors.live" | "monitor")
    }

    /// Drag step for wall entities: slide in the wall plane.
    pub fn drag_wall(&mut self, i: usize, u: f32, v: f32, snap: bool) {
        let mut p = self.placements[i];
        let (u, v) = if snap { (snap_to(u, 0.25), snap_to(v, 0.25)) } else { (u, v) };
        match self.meta.entities[i].mount {
            Mount::WallX => {
                p.pos.z = u;
                p.pos.y = v;
            }
            Mount::WallZ => {
                p.pos.x = u;
                p.pos.y = v;
            }
            _ => {}
        }
        self.set_carrying(i, p);
    }

    pub fn rotate_to(&mut self, i: usize, yaw: f32, snap: bool) {
        if !self.meta.entities[i].mount.rotates() {
            return;
        }
        let yaw = if snap { snap_to(yaw, 15f32.to_radians()) } else { yaw };
        let mut p = self.placements[i];
        p.yaw = wrap_angle(yaw);
        self.set_carrying(i, p);
    }
}

pub fn home(e: &crate::scene_meta::EntityMeta) -> Placement {
    Placement { pos: e.pivot, yaw: e.yaw }
}

fn snap_to(v: f32, step: f32) -> f32 {
    (v / step).round() * step
}

pub fn wrap_angle(a: f32) -> f32 {
    let t = std::f32::consts::TAU;
    let mut a = a.rem_euclid(t);
    if a > std::f32::consts::PI {
        a -= t;
    }
    a
}

fn round3(v: f32) -> f32 {
    (v * 1000.0).round() / 1000.0
}
