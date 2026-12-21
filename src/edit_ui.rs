//! Editing the room by hand: delete, duplicate, turn, move to another wall,
//! pictures on the walls (dropped from Explorer or chosen), and the
//! right-click menu that offers all of it. Every change is one revision with
//! an Undo on its toast.

use std::path::{Path, PathBuf};

use glam::Vec2;
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, Context, SharedString, Window};
use serde_json::{json, Value};

use crate::app::{Kind, ToastKind, Twinhaus};
use crate::scene_meta::Mount;
use crate::ui::*;

#[derive(Clone, Copy, Debug)]
pub struct ContextMenu {
    pub target: Option<usize>,
    /// Window position of the click.
    pub at: Vec2,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuAction {
    Ask,
    Focus,
    Turn,
    Duplicate,
    MoveToWall(&'static str),
    Picture,
    Reset,
    Delete,
    HangPicture,
    Rooms,
    House,
    ResetView,
    Walls,
}

/// Picture files kept with the house (copied in so they survive the original moving).
pub fn store_picture(src: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(src).ok()?;
    image::guess_format(&bytes).ok()?;
    // FNV-1a: same picture, same file.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in &bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("png").to_ascii_lowercase();
    let stem: String = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("picture")
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-')
        .take(24)
        .collect();
    let dir = crate::app::data_dir().join("pictures");
    std::fs::create_dir_all(&dir).ok()?;
    let dst = dir.join(format!("{stem}-{:08x}.{ext}", h as u32));
    if !dst.exists() {
        std::fs::write(&dst, &bytes).ok()?;
    }
    Some(dst)
}

pub fn is_image(p: &Path) -> bool {
    matches!(
        p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif")
    )
}

impl Twinhaus {
    // ---- one undoable path for hand edits ------------------------------------------

    /// Applies ops as a hand edit: one revision, the change animates in, and
    /// the toast offers Undo.
    pub fn user_ops(&mut self, ops: Value, label: &str, cx: &mut Context<Self>) -> Vec<crate::home::OpOutcome> {
        if self.house_view.is_some() {
            self.exit_house_view(None, cx);
        }
        self.sync_layout();
        let base = self.record("Your changes", "you");
        let before = self.placements_by_name();
        self.batching = true;
        let ops: Vec<Value> = ops.as_array().cloned().unwrap_or_default();
        let start_room = self.house.active;
        let outcomes = self.run_ops(ops, cx);
        self.sync_layout();
        self.batching = false;
        let rev = self.record(label.to_string(), "you");
        let n = outcomes.len();
        if self.house.active == start_room {
            self.animate_changes(&before, crate::chat::stagger_for(n));
        } else {
            self.animate_changes(&Default::default(), crate::chat::stagger_for(self.layout.len()).min(0.09));
        }
        if let Some(bad) = outcomes.iter().find(|o| !o.ok) {
            self.toast(format!("Couldn't do that: {}", bad.text), ToastKind::Warn, cx);
        } else if rev != base {
            self.toast_undo(label.to_string(), base, cx);
        }
        self.upload_pictures(cx);
        cx.notify();
        outcomes
    }

    fn entity_name(&self, i: usize) -> String {
        self.layout.meta.entities[i].name.clone()
    }

    pub fn delete_entity(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.layout.len() {
            return;
        }
        let (name, label) = (self.entity_name(i), self.label(i));
        self.select(None, cx);
        self.user_ops(json!([{ "remove": name }]), &format!("Deleted {label}"), cx);
    }

    /// Ops that recreate a sample piece as a regular item (so it can be
    /// duplicated, restyled or moved to another wall).
    fn item_ops_for(&self, i: usize, wall: Option<&str>, offset: Vec2) -> Value {
        let e = &self.layout.meta.entities[i];
        let p = self.layout.placements[i];
        let kind = if self.home.item(&e.name).is_some() { e.kind.clone() } else { crate::home::template_kind(&e.name).to_string() };
        let ext = e.max - e.min;
        let mut add = serde_json::Map::new();
        add.insert("kind".into(), json!(kind));
        add.insert("label".into(), json!(self.label(i)));
        if let Some(item) = self.home.item(&e.name) {
            for (k, v) in [
                ("color", item.color.clone()),
                ("material", item.material.clone()),
                ("image", item.image.clone()),
                ("hue", item.hue.clone()),
            ] {
                if let Some(v) = v {
                    add.insert(k.into(), json!(v));
                }
            }
            if let Some(s) = item.size {
                add.insert("size".into(), json!(s));
            }
            if let Some(n) = item.inches {
                add.insert("inches".into(), json!(n));
            }
            if let Some(parts) = &item.parts {
                add.insert("parts".into(), parts.clone());
            }
        } else if let Some(h) = self.light_dev(i).and_then(|d| d.hue_id.clone()) {
            add.insert("hue".into(), json!(h));
        }
        let room = self.home.room.clone();
        match (e.mount, wall) {
            (Mount::WallX | Mount::WallZ, w) => {
                let along_now = if e.mount == Mount::WallX { p.pos.z } else { p.pos.x };
                let w = w.map(str::to_string).unwrap_or_else(|| {
                    if e.mount == Mount::WallX {
                        if p.pos.x < room.w / 2.0 {
                            "left".into()
                        } else {
                            "right".into()
                        }
                    } else if p.pos.z < room.d / 2.0 {
                        "back".into()
                    } else {
                        "front".into()
                    }
                });
                let size = if e.mount == Mount::WallX { [ext.z, ext.y, ext.x] } else { [ext.x, ext.y, ext.z] };
                if !add.contains_key("size") && kind != "tv" {
                    add.insert("size".into(), json!(size));
                }
                if kind == "tv" && !add.contains_key("inches") {
                    let diag = (size[0] * size[0] + size[1] * size[1]).sqrt() * 12.0;
                    add.insert("inches".into(), json!((diag * 0.97).round()));
                }
                let max = if matches!(w.as_str(), "left" | "right") { room.d } else { room.w };
                let along = if wall.is_some() { max / 2.0 } else { (along_now + offset.x).clamp(0.5, max - 0.5) };
                add.insert("wall".into(), json!(w));
                add.insert("at".into(), json!([along, p.pos.y]));
            }
            _ => {
                if !add.contains_key("size") && kind != "custom" {
                    add.insert("size".into(), json!([ext.x, ext.y, ext.z]));
                }
                add.insert("at".into(), json!([p.pos.x + offset.x, p.pos.z + offset.y]));
                add.insert("yaw".into(), json!(p.yaw.to_degrees()));
                if p.pos.y > 0.01 {
                    add.insert("y".into(), json!(p.pos.y));
                }
            }
        }
        json!({ "add": add })
    }

    pub fn duplicate_entity(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.layout.len() {
            return;
        }
        let label = self.label(i);
        let ops = json!([self.item_ops_for(i, None, Vec2::new(1.5, 1.0))]);
        self.user_ops(ops, &format!("Duplicated {label}"), cx);
    }

    /// Hangs a wall piece on another wall.
    pub fn move_to_wall(&mut self, i: usize, wall: &'static str, cx: &mut Context<Self>) {
        if i >= self.layout.len() {
            return;
        }
        let name = self.entity_name(i);
        let label = self.label(i);
        let ops = if self.home.item(&name).is_some() {
            let y = self.layout.placements[i].pos.y;
            let max = if matches!(wall, "left" | "right") { self.home.room.d } else { self.home.room.w };
            json!([{ "move": { "id": name, "wall": wall, "at": [max / 2.0, y] } }])
        } else {
            // A sample piece becomes a regular item on the new wall.
            json!([{ "remove": name }, self.item_ops_for(i, Some(wall), Vec2::ZERO)])
        };
        self.select(None, cx);
        self.user_ops(ops, &format!("Moved {label} to the {wall} wall"), cx);
    }

    pub fn turn_entity(&mut self, i: usize, degrees: f32, cx: &mut Context<Self>) {
        self.rotate_by(i, degrees, cx);
    }

    // ---- pictures ------------------------------------------------------------------

    /// Loads picture textures the scene needs (off the UI thread).
    pub fn upload_pictures(&mut self, cx: &mut Context<Self>) {
        let mut wanted: Vec<String> = self.home.items.iter().filter_map(|i| i.image.clone()).collect();
        for r in &self.house.rooms {
            wanted.extend(r.items.iter().filter_map(|i| i.image.clone()));
        }
        wanted.sort();
        wanted.dedup();
        for path in wanted {
            let key = crate::prefabs::picture_key(&path);
            if !self.pictures.insert(key.clone()) {
                continue;
            }
            let task = cx.background_executor().spawn(async move {
                let img = image::open(&path).ok()?;
                let img = img.thumbnail(1024, 1024).to_rgba8();
                Some((img.width(), img.height(), img.into_raw()))
            });
            cx.spawn(async move |this, cx| {
                if let Some((w, h, rgba)) = task.await {
                    let _ = this.update(cx, |app, cx| {
                        if let Some(v) = app.viewport.borrow_mut().as_mut() {
                            v.set_live_frame(&key, w, h, rgba);
                        }
                        cx.notify();
                    });
                }
            })
            .detach();
        }
    }

    /// The wall under a window point: (wall, along, height).
    pub fn wall_at(&self, window_pt: Vec2) -> (&'static str, f32, f32) {
        let room = crate::scene_meta::room();
        let p = window_pt - self.viewport_origin();
        let (o, d) = self.view_ray(p);
        let mut best: Option<(f32, &'static str, f32, f32)> = None;
        for (wall, axis, value) in [("back", 2usize, 0.0f32), ("left", 0, 0.0)] {
            if let Some(hit) = crate::math::ray_plane(o, d, axis, value) {
                let along = if axis == 2 { hit.x } else { hit.z };
                let max = if axis == 2 { room.x } else { room.z };
                let t = (hit - o).length();
                if (0.0..=max).contains(&along) && (0.0..=room.y).contains(&hit.y) && best.is_none_or(|b| t < b.0) {
                    best = Some((t, wall, along, hit.y));
                }
            }
        }
        match best {
            Some((_, w, along, y)) => (w, along, y.clamp(2.0, (room.y - 1.5).max(2.0))),
            None => ("back", room.x / 2.0, (room.y * 0.55).min(5.0)),
        }
    }

    /// Hangs a picture where the user dropped or pointed.
    pub fn place_picture(&mut self, src: &Path, window_pt: Vec2, cx: &mut Context<Self>) {
        let Some(path) = store_picture(src) else {
            self.toast("That file isn't a picture Twinhaus can read", ToastKind::Warn, cx);
            return;
        };
        let (wall, along, y) = self.wall_at(window_pt);
        let name = src.file_stem().and_then(|s| s.to_str()).unwrap_or("Picture").replace(['_', '-'], " ");
        let ops = json!([{ "add": { "kind": "art", "label": name, "wall": wall, "at": [along, y], "image": path.to_string_lossy() } }]);
        self.user_ops(ops, &format!("Hung {name}"), cx);
    }

    /// Picks a file and shows it on the selected art, poster or photo frame.
    pub fn choose_picture(&mut self, i: usize, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect("picker:picture") {
            return;
        }
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a picture".into()),
        });
        let name = self.entity_name(i);
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(p) = paths.into_iter().next() {
                    let _ = this.update(cx, |app, cx| {
                        let Some(stored) = store_picture(&p) else {
                            app.toast("That file isn't a picture Twinhaus can read", ToastKind::Warn, cx);
                            return;
                        };
                        app.user_ops(json!([{ "set": { "id": name, "image": stored.to_string_lossy() } }]), "Changed the picture", cx);
                    });
                }
            }
        })
        .detach();
    }

    /// Picks a picture file and hangs it at a window point.
    pub fn hang_picture_at(&mut self, at: Vec2, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect("picker:plan") {
            return;
        }
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Hang a picture".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(p) = paths.into_iter().next() {
                    let _ = this.update(cx, |app, cx| app.place_picture(&p, at, cx));
                }
            }
        })
        .detach();
    }

    // ---- the right-click menu ---------------------------------------------------------

    pub fn open_context_menu(&mut self, window_pt: Vec2, cx: &mut Context<Self>) {
        let p = window_pt - self.viewport_origin();
        let target = self.pick(p).map(|(i, _)| i);
        if target.is_some() {
            self.select(target, cx);
        }
        self.motions.reset("ctx-menu");
        self.context_menu = Some(ContextMenu { target, at: window_pt });
        cx.notify();
    }

    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            cx.notify();
        }
    }

    pub fn menu_items(&self, menu: &ContextMenu) -> Vec<(MenuAction, String)> {
        let mut v = Vec::new();
        match menu.target {
            Some(i) if i < self.layout.len() => {
                let e = &self.layout.meta.entities[i];
                let label = self.label(i);
                v.push((MenuAction::Ask, format!("Ask the AI about the {}", label.to_lowercase())));
                v.push((MenuAction::Focus, "Look at it".into()));
                if e.mount.rotates() {
                    v.push((MenuAction::Turn, "Turn 90°".into()));
                }
                v.push((MenuAction::Duplicate, "Duplicate".into()));
                if matches!(e.mount, Mount::WallX | Mount::WallZ) {
                    let p = self.layout.placements[i].pos;
                    let room = crate::scene_meta::room();
                    let current = if e.mount == Mount::WallX {
                        if p.x < room.x / 2.0 {
                            "left"
                        } else {
                            "right"
                        }
                    } else {
                        "back"
                    };
                    for w in ["left", "back", "right"] {
                        if w != current {
                            v.push((MenuAction::MoveToWall(w), format!("Move to the {w} wall")));
                        }
                    }
                }
                if crate::prefabs::shows_picture(&e.kind) || (self.home.item(&e.name).is_none() && e.name.contains("art")) {
                    v.push((MenuAction::Picture, "Choose a picture".into()));
                }
                if !self.layout.is_home(i) {
                    v.push((MenuAction::Reset, "Put it back".into()));
                }
                let _ = Kind::of(&e.kind);
                v.push((MenuAction::Delete, format!("Delete {}", label.to_lowercase())));
            }
            _ => {
                v.push((MenuAction::HangPicture, "Hang a picture here".into()));
                v.push((MenuAction::Rooms, "Add a furnished room".into()));
                v.push((
                    MenuAction::House,
                    if self.house_view.is_some() { "Back to the room".into() } else { "See the whole house".into() },
                ));
                v.push((MenuAction::Walls, if self.cutaway { "Show walls".into() } else { "Cutaway".into() }));
                v.push((MenuAction::ResetView, "Reset view".into()));
            }
        }
        v
    }

    pub fn run_menu(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.take() else { return };
        self.focus_shell(window, cx);
        let target = menu.target.filter(|i| *i < self.layout.len());
        match (action, target) {
            (MenuAction::Ask, Some(i)) => {
                self.select(Some(i), cx);
                self.studio.chip_dismissed = None;
                self.studio.tab = crate::studio::Tab::Studio;
                if let Some(c) = &self.studio.composer {
                    let fh = c.read(cx).focus_handle();
                    fh.focus(window, cx);
                }
            }
            (MenuAction::Focus, Some(i)) => self.focus_on(i, cx),
            (MenuAction::Turn, Some(i)) => self.turn_entity(i, 90.0, cx),
            (MenuAction::Duplicate, Some(i)) => self.duplicate_entity(i, cx),
            (MenuAction::MoveToWall(w), Some(i)) => self.move_to_wall(i, w, cx),
            (MenuAction::Picture, Some(i)) => self.choose_picture(i, cx),
            (MenuAction::Reset, Some(i)) => self.reset_entity(i, cx),
            (MenuAction::Delete, Some(i)) => self.delete_entity(i, cx),
            (MenuAction::HangPicture, _) => self.hang_picture_at(menu.at, cx),
            (MenuAction::Rooms, _) => self.house_ui.sheet = crate::house_ui::Sheet::Rooms,
            (MenuAction::House, _) => self.toggle_house_view(cx),
            (MenuAction::Walls, _) => self.cutaway = !self.cutaway,
            (MenuAction::ResetView, _) => self.reset_view(cx),
            _ => {}
        }
        cx.notify();
    }

    fn context_menu_surface(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(menu) = self.context_menu else {
            return div().into_any_element();
        };
        let items = self.menu_items(&menu);
        let f = self.motions.sample("ctx-menu", crate::motion::pop(true));
        let w = 236.0;
        let title = menu.target.filter(|i| *i < self.layout.len()).map(|i| self.label(i));
        let mut list = div()
            .id("ctx-menu")
            .w(px(w))
            .opacity(f.target().alpha())
            .flex()
            .flex_col()
            .p(px(6.0))
            .rounded(px(12.0))
            .bg(glass(0.97))
            .shadow(soft_shadow())
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(gpui::MouseButton::Right, |_, _, cx| cx.stop_propagation());
        if let Some(t) = title {
            list = list.child(
                div()
                    .px(px(10.0))
                    .pt(px(4.0))
                    .pb(px(6.0))
                    .font_family(TITLE_FONT)
                    .text_size(px(17.0))
                    .text_color(rgb(TEXT))
                    .truncate()
                    .child(t),
            );
        }
        for (k, (action, label)) in items.into_iter().enumerate() {
            let danger = action == MenuAction::Delete;
            let a = action.clone();
            list = list.child(
                crate::ui::base_button(SharedString::from(format!("ctx-{k}")))
                    .role(gpui::Role::MenuItem)
                    .line_height(gpui::phi())
                    .accessibility_label(label.clone())
                    .justify_start()
                    .min_h(px(32.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .text_size(px(T_SM))
                    .text_color(if danger { rgb(BAD) } else { rgb(MUTED) })
                    .cursor_pointer()
                    .hover(move |s| if danger { s.bg(rgb(0x3a1d17)) } else { s.bg(rgb(CARD_HI)).text_color(rgb(TEXT)) })
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        crate::kit_gate::record_intent("edit_ui.rs:1");
                        this.run_menu(a.clone(), window, cx)
                    })),
            );
        }
        list.into_any_element()
    }

    pub fn context_menu_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.context_menu?;
        let h = self.menu_items(&menu).len() as f32 * 32.0 + 14.0;
        let x = menu.at.x.min(self.win.x - 244.0).max(8.0);
        let y = menu.at.y.min(self.win.y - h - 8.0).max(8.0);
        let owner = cx.entity().downgrade();
        Some(
            gpui_kit::base::Popover::new("object-context-menu")
                .open(true)
                .absolute()
                .left(px(x))
                .top(px(y))
                .trigger(crate::ui::base_button("context-anchor").size_0().tab_stop(false))
                .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                    if !*open {
                        this.close_context_menu(cx);
                    }
                }))
                .content(move |_, _, cx| {
                    owner.update(cx, |app, cx| app.context_menu_surface(cx)).unwrap_or_else(|_| div().into_any_element())
                })
                .into_any_element(),
        )
    }
}
