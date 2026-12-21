//! The whole house at once: every room as a dollhouse, laid out where it sits
//! in the floor plan (or side by side). Double-click a room or its label to
//! go in; Esc comes back out.

use std::collections::BTreeMap;
use std::time::Duration;

use glam::{Vec2, Vec3};
use gpui::prelude::*;
use gpui::{div, px, rgb, Animation, AnimationExt as _, AnyElement, Context, SharedString};

use crate::app::Twinhaus;
use crate::layout::{Layout, SavedPlacement};
use crate::scene_meta::{self, SceneMeta};
use crate::ui::*;

pub struct ViewRoom {
    pub index: usize,
    pub name: String,
    pub offset: Vec3,
    pub size: Vec3,
}

pub struct HouseView {
    pub layout: Layout,
    pub rooms: Vec<ViewRoom>,
}

impl HouseView {
    /// Every lamp in the house, lit to `intensity`.
    pub fn lamps(&self, intensity: f32) -> Vec<crate::gpu::FrameLight> {
        if intensity <= 0.0 {
            return Vec::new();
        }
        let light = |(i, e): (usize, &scene_meta::EntityMeta)| {
            let (pos, axis) = self.layout.light(i)?;
            Some(crate::gpu::FrameLight { pos, axis, color: crate::hero::LAMP, on: true, intensity, form: e.form? })
        };
        self.layout.meta.entities.iter().enumerate().filter_map(light).collect()
    }
}

/// Gap between rooms that have no plan position.
const GAP: f32 = 4.0;

/// Where each room sits: its plan origin when it came from a floor plan,
/// otherwise a row after the planned ones.
pub fn arrange(rooms: &[(Option<[f32; 2]>, f32, f32)]) -> Vec<Vec3> {
    let planned_end = rooms.iter().filter_map(|(o, w, _)| o.map(|o| o[0] + w)).fold(0.0f32, f32::max);
    let mut x = if planned_end > 0.0 { planned_end + GAP } else { 0.0 };
    rooms
        .iter()
        .map(|(origin, w, _)| match origin {
            Some(o) => Vec3::new(o[0].max(0.0), 0.0, o[1].max(0.0)),
            None => {
                let at = Vec3::new(x, 0.0, 0.0);
                x += w + GAP;
                at
            }
        })
        .collect()
}

impl Twinhaus {
    pub fn toggle_house_view(&mut self, cx: &mut Context<Self>) {
        if self.house_view.is_some() {
            self.exit_house_view(None, cx);
        } else {
            self.enter_house_view(cx);
        }
    }

    pub fn enter_house_view(&mut self, cx: &mut Context<Self>) {
        if self.house_view.is_some() {
            return;
        }
        self.sync_layout();
        self.save_house();
        self.select(None, cx);
        self.close_sheet(cx);
        let rooms = self.house.rooms.clone();
        let offsets = arrange(&rooms.iter().map(|r| (r.origin, r.room.w, r.room.d)).collect::<Vec<_>>());
        let compiled: Vec<crate::home::Compiled> = rooms.iter().map(|r| crate::home::compile(r, Some(&self.template))).collect();

        // One scene, one layout: entity names are prefixed per room.
        let mut meta = SceneMeta::default();
        let mut placed: BTreeMap<String, SavedPlacement> = BTreeMap::new();
        let mut view_rooms = Vec::new();
        let mut extent = Vec3::ZERO;
        for (k, (room, c)) in rooms.iter().zip(&compiled).enumerate() {
            let off = offsets[k];
            let prefix = format!("r{k}/");
            let base = meta.entities.len();
            for e in &c.meta.entities {
                let mut e = e.clone();
                e.name = format!("{prefix}{}", e.name);
                e.pivot += off;
                e.min += off;
                e.max += off;
                e.parent = e.parent.map(|p| p + base);
                meta.entities.push(e);
            }
            for (name, p) in &room.placed {
                placed.insert(format!("{prefix}{name}"), SavedPlacement { pos: (Vec3::from_array(p.pos) + off).to_array(), yaw: p.yaw });
            }
            let size = Vec3::new(room.room.w, room.room.peak(), room.room.d);
            extent = extent.max(off + size);
            view_rooms.push(ViewRoom { index: k, name: room.name.clone(), offset: off, size });
        }
        if let Some(lib) = &self.library {
            let pieces: Vec<crate::gpu_scene::Piece> = compiled
                .iter()
                .enumerate()
                .map(|(k, c)| crate::gpu_scene::Piece {
                    compiled: c,
                    template: rooms[k].template.is_some(),
                    offset: offsets[k],
                    prefix: format!("r{k}/"),
                })
                .collect();
            let scene = crate::gpu_scene::build_pieces(lib, &pieces);
            if let Some(v) = self.viewport.borrow_mut().as_mut() {
                v.set_scene(scene);
            }
        }
        scene_meta::set_room(extent.x, extent.y, extent.z);
        scene_meta::set_roof(scene_meta::Roof::Flat, extent.y, extent.y);
        let mut layout = Layout::new(meta);
        layout.load(&placed);
        self.house_view = Some(HouseView { layout, rooms: view_rooms });
        // Pull back until the whole house fits.
        let mut to = self.cam;
        to.target = Vec3::new(extent.x * 0.5, 1.5, extent.z * 0.5);
        to.dist = extent.x.max(extent.z) * 1.15 + 8.0;
        to.pitch = to.pitch.max(0.75);
        self.animate_camera(to, 0.9);
        self.room_switched = std::time::Instant::now() - crate::house_ui::FADE;
        cx.notify();
    }

    /// Back to one room (`target`, or the one that was open), diving in.
    pub fn exit_house_view(&mut self, target: Option<usize>, cx: &mut Context<Self>) {
        let Some(hv) = self.house_view.take() else { return };
        let from = self.cam;
        let active = self.house.active;
        self.rebuild_home();
        match target {
            Some(i) if i != active => {
                self.switch_room(i, cx);
            }
            _ => {
                // Dive from where we were looking toward the room.
                let off = hv.rooms.iter().find(|r| r.index == active).map(|r| r.offset).unwrap_or(Vec3::ZERO);
                self.cam = from;
                self.cam.target -= off;
                let to = self.default_camera();
                self.animate_camera(to, 0.8);
            }
        }
        cx.notify();
    }

    /// The room under a viewport point (for double-click), in house view.
    pub fn house_room_at(&self, p: Vec2) -> Option<usize> {
        let hv = self.house_view.as_ref()?;
        let (o, d) = self.view_ray(p);
        let hit = crate::math::ray_plane(o, d, 1, 0.0)?;
        hv.rooms
            .iter()
            .find(|r| hit.x >= r.offset.x && hit.x <= r.offset.x + r.size.x && hit.z >= r.offset.z && hit.z <= r.offset.z + r.size.z)
            .map(|r| r.index)
    }

    /// Screen rectangles of the room labels (for the input mask).
    pub fn house_label_rects(&self) -> Vec<[f32; 4]> {
        self.house_labels().into_iter().map(|(_, p)| [p.x - 72.0, p.y - 18.0, 144.0, 40.0]).collect()
    }

    fn house_labels(&self) -> Vec<(usize, Vec2)> {
        let Some(hv) = &self.house_view else { return Vec::new() };
        let size = self.viewport_size();
        let origin = self.viewport_origin();
        hv.rooms
            .iter()
            .filter_map(|r| {
                let top = r.offset + Vec3::new(r.size.x * 0.5, r.size.y + 1.2, r.size.z * 0.5);
                self.cam.project(size, top).map(|p| (r.index, origin + p))
            })
            .collect()
    }

    /// Floating labels over each room.
    pub fn house_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let hv = self.house_view.as_ref()?;
        let mut root = div().absolute().top_0().left_0().size_full();
        for (k, (index, p)) in self.house_labels().into_iter().enumerate() {
            let Some(r) = hv.rooms.iter().find(|r| r.index == index) else { continue };
            let open = index == self.house.active;
            root = root.child(
                div()
                    .id(SharedString::from(format!("hv-room-{index}")))
                    .absolute()
                    .left(px(p.x - 70.0))
                    .top(px(p.y - 16.0))
                    .w(px(140.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(1.0))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(10.0))
                    .bg(glass(0.82))
                    .when(open, |el| el.border_1().border_color(rgb(ACCENT)))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(CARD_HI)))
                    .child(div().font_family(TITLE_FONT).text_size(px(15.0)).text_color(rgb(TEXT)).truncate().child(r.name.clone()))
                    .child(div().text_size(px(10.0)).text_color(rgb(DIM)).child(format!("{:.0} × {:.0} ft", r.size.x, r.size.z)))
                    .on_click(cx.listener(move |this, _, _, cx| this.exit_house_view(Some(index), cx)))
                    .with_animation(
                        SharedString::from(format!("hv-in-{index}")),
                        Animation::new(Duration::from_millis(300 + k as u64 * 70)).with_easing(gpui::ease_out_quint()),
                        |el, v| el.opacity(v),
                    ),
            );
        }
        root = root.child(
            div().absolute().bottom(px(16.0)).left_0().right_0().flex().justify_center().child(
                div()
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(9.0))
                    .bg(glass(0.7))
                    .text_size(px(T_XS))
                    .text_color(rgb(MUTED))
                    .child("Double-click a room or its name to go in · Esc to come back"),
            ),
        );
        Some(root.into_any_element())
    }
}
