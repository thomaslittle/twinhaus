//! The house around the open room: the room switcher in the top bar, the
//! rooms sheet (open, add, rename, duplicate, delete), the revision history
//! (restore, named versions, export, import) and the fade between rooms.

use std::path::PathBuf;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, Context, Entity, FontWeight, PathPromptOptions, SharedString, Window};
use gpui_kit::base::TestSupportExt as _;

use crate::app::{ToastKind, Twinhaus};
use crate::house::{self, House};
use crate::ui::*;
use gpui::Focusable;
use gpui_kit::component::input::{Input, InputEvent, InputState};

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Sheet {
    #[default]
    None,
    Rooms,
    History,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NameTarget {
    Room(usize),
    Version,
}

#[derive(Default)]
pub struct HouseUi {
    pub sheet: Sheet,
    pub editing: Option<NameTarget>,
    pub input: Option<Entity<InputState>>,
    pub name_save_focus: Option<gpui::FocusHandle>,
    /// Room waiting for a second click to confirm deletion.
    pub confirm_delete: Option<usize>,
}

/// How long the fade between rooms lasts.
pub const FADE: Duration = Duration::from_millis(650);

impl Twinhaus {
    // ---- state ------------------------------------------------------------------

    pub fn open_sheet(&mut self, sheet: Sheet, cx: &mut Context<Self>) {
        if self.house_ui.editing.is_some() {
            self.commit_name(cx);
        }
        self.motions.reset("rooms-sheet");
        self.motions.reset("history-sheet");
        self.house_ui.sheet = if self.house_ui.sheet == sheet { Sheet::None } else { sheet };
        if self.house_ui.sheet == Sheet::History {
            self.history_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
        }
        self.house_ui.editing = None;
        self.house_ui.confirm_delete = None;
        cx.notify();
    }

    pub fn close_sheet(&mut self, cx: &mut Context<Self>) {
        if self.house_ui.sheet != Sheet::None || self.house_ui.editing.is_some() {
            if self.house_ui.editing.is_some() {
                self.commit_name(cx);
            }
            self.house_ui.sheet = Sheet::None;
            self.house_ui.editing = None;
            self.house_ui.confirm_delete = None;
            cx.notify();
        }
    }

    pub(crate) fn name_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(input) = &self.house_ui.input {
            return input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx));
        self.house_ui.name_save_focus = Some(cx.focus_handle());
        cx.subscribe_in(&input, window, |app, input, event: &InputEvent, window, cx| {
            if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) || app.house_ui.editing.is_none() {
                return;
            }
            // A queued blur from an earlier editor session must not commit a refocused draft.
            if matches!(event, InputEvent::Blur) && input.focus_handle(cx).is_focused(window) && window.is_window_active() {
                return;
            }
            let restore = matches!(event, InputEvent::PressEnter { .. })
                || app.house_ui.name_save_focus.as_ref().is_some_and(|focus| focus.is_focused(window));
            app.commit_name(cx);
            if restore {
                app.restore_name_focus(window, cx);
            }
        })
        .detach();
        self.house_ui.input = Some(input.clone());
        input
    }

    pub(crate) fn commit_name_blur(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.house_ui.editing.is_none() {
            return;
        }
        let blurred = self.house_ui.input.as_ref().is_some_and(|input| !input.focus_handle(cx).is_focused(window));
        if blurred {
            let save_was_focused = self.house_ui.name_save_focus.as_ref().is_some_and(|focus| focus.is_focused(window));
            self.commit_name(cx);
            if save_was_focused {
                self.restore_name_focus(window, cx);
            }
        }
    }

    pub fn begin_name(&mut self, target: NameTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.house_ui.editing.is_some() {
            self.commit_name(cx);
        }
        let initial = match target {
            NameTarget::Room(i) => self.house.rooms.get(i).map(|r| r.name.clone()).unwrap_or_default(),
            NameTarget::Version => String::new(),
        };
        let input = self.name_input(window, cx);
        input.update(cx, |t, cx| {
            t.set_placeholder(
                match target {
                    NameTarget::Room(_) => "Room name",
                    NameTarget::Version => "Name this version, e.g. Before the loft",
                },
                window,
                cx,
            );
            t.set_value(initial, window, cx);
            t.select_all(window, cx);
        });
        let focus = input.focus_handle(cx);
        focus.focus(window, cx);
        self.house_ui.editing = Some(target);
        self.house_ui.confirm_delete = None;
        cx.notify();
    }

    pub fn commit_name(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.house_ui.editing.take() else { return };
        let text = self.house_ui.input.as_ref().map(|i| i.read(cx).value().trim().to_string()).unwrap_or_default();
        if text.is_empty() {
            cx.notify();
            return;
        }
        match target {
            NameTarget::Room(i) => self.rename_room(i, &text, cx),
            NameTarget::Version => self.save_version(&text, cx),
        }
        cx.notify();
    }

    /// Pins the current state under a name the user chose.
    pub fn save_version(&mut self, name: &str, cx: &mut Context<Self>) {
        self.sync_layout();
        self.save_house();
        self.history.record(&self.house, name.trim(), "named");
        self.toast(format!("Saved \u{201c}{}\u{201d}", name.trim()), ToastKind::Ok, cx);
    }

    pub fn export_house(&mut self, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect("picker:export-house") {
            return;
        }
        self.sync_layout();
        self.save_house();
        let dir = dirs_documents();
        let name = format!("{}.twinhaus.json", sanitize(&self.house.name));
        let rx = cx.prompt_for_new_path(&dir, Some(&name));
        let house = self.house.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = rx.await {
                let ok = serde_json::to_string_pretty(&house).ok().is_some_and(|t| std::fs::write(&path, t).is_ok());
                let _ = this.update(cx, |app, cx| {
                    if ok {
                        app.toast(
                            format!("Exported to {}", path.file_name().and_then(|n| n.to_str()).unwrap_or("file")),
                            ToastKind::Ok,
                            cx,
                        );
                    } else {
                        app.toast("Couldn't write that file", ToastKind::Warn, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub fn import_house(&mut self, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect("picker:import-house") {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import a Twinhaus house".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(path) = paths.into_iter().next() {
                    let _ = this.update(cx, |app, cx| app.import_from(&path, cx));
                }
            }
        })
        .detach();
    }

    pub fn import_from(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        match House::from_file(path) {
            Ok(h) => {
                let rooms = h.rooms.len();
                // The current house stays in History, so an import is undoable.
                self.sync_layout();
                self.record("Before import", "you");
                self.replace_house(h, "Imported a house", cx);
                self.toast(format!("Imported {rooms} {}", if rooms == 1 { "room" } else { "rooms" }), ToastKind::Ok, cx);
                self.close_sheet(cx);
            }
            Err(e) => self.toast(e, ToastKind::Warn, cx),
        }
    }

    // ---- top bar ----------------------------------------------------------------

    /// "Garden studio ⌄  18 × 12 × 9 ft · 3 rooms" next to the brand.
    pub fn room_switcher(&self, cx: &mut Context<Self>) -> AnyElement {
        let r = &self.home.room;
        let rooms = self.house.rooms.len();
        let dims = if r.roof_kind() == crate::scene_meta::Roof::Flat {
            format!("{} × {} × {} ft", fmt(r.w), fmt(r.d), fmt(r.h))
        } else {
            format!("{} × {} ft, {} ft at the peak", fmt(r.w), fmt(r.d), fmt(r.peak()))
        };
        let meta = if self.house_view.is_some() {
            format!("{rooms} {}", if rooms == 1 { "room" } else { "rooms" })
        } else if rooms > 1 {
            format!("{dims} · {rooms} rooms")
        } else {
            dims
        };
        let open = self.house_ui.sheet == Sheet::Rooms;
        crate::ui::base_button("room-switcher")
            .items_start()
            .text_align(gpui::TextAlign::Left)
            .line_height(gpui::phi())
            .accessibility_label(format!("Rooms: {}", self.home.name))
            .line_height(gpui::phi())
            .flex()
            .flex_col()
            .px(px(10.0))
            .py(px(5.0))
            .rounded(px(10.0))
            .cursor_pointer()
            .when(open, |el| el.bg(rgb(CARD_HI)))
            .hover(|s| s.bg(rgb(CARD_HI)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(T_MD))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(TEXT))
                            .max_w(px(220.0))
                            .truncate()
                            .child(if self.house_view.is_some() { "The whole house".to_string() } else { self.home.name.clone() }),
                    )
                    .child(icon(if open { "up" } else { "down" }, 12.0, rgb(DIM))),
            )
            .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(meta))
            .on_click(cx.listener(|this, _, _, cx| {
                crate::kit_gate::record_intent("house_ui.rs:1");
                this.open_sheet(Sheet::Rooms, cx)
            }))
            .into_any_element()
    }

    // ---- sheets -----------------------------------------------------------------

    pub fn rooms_sheet(&self, cx: &mut Context<Self>) -> AnyElement {
        let editing = self.house_ui.editing;
        let input = self.house_ui.input.clone();
        let only_one = self.house.rooms.len() <= 1;
        let mut list = div().flex().flex_col().gap(px(2.0));
        for (i, room) in self.house.rooms.iter().enumerate() {
            let active = i == self.house.active;
            let group: SharedString = format!("room-row-{i}").into();
            let pieces = if active { self.layout.len() } else { room.count(&self.template) };
            let meta =
                format!("{} × {} ft · {} {}", fmt(room.room.w), fmt(room.room.d), pieces, if pieces == 1 { "piece" } else { "pieces" });
            let confirming = self.house_ui.confirm_delete == Some(i);
            let name_cell: AnyElement = match (editing, &input) {
                (Some(crate::house_ui::NameTarget::Room(j)), Some(inp)) if j == i => div()
                    .flex_1()
                    .min_w(px(0.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(7.0))
                    .bg(rgb(BG))
                    .child(name_editor(inp, "Room name"))
                    .into_any_element(),
                _ => crate::ui::base_button(SharedString::from(format!("room-open-{i}")))
                    .accessibility_label(format!("Open {}", room.name))
                    .line_height(gpui::phi())
                    .selected(active)
                    .aria_toggled(if active { gpui::accesskit::Toggled::True } else { gpui::accesskit::Toggled::False })
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .items_start()
                    .text_align(gpui::TextAlign::Left)
                    .when(!active, |el| {
                        el.on_click(cx.listener(move |this, _, _, cx| {
                            crate::kit_gate::record_intent("house_ui.rs:2");
                            {
                                this.switch_room(i, cx);
                                this.close_sheet(cx);
                            }
                        }))
                    })
                    .gap(px(1.0))
                    .child(
                        div()
                            .text_size(px(T_SM + 0.5))
                            .text_color(if active { rgb(TEXT) } else { rgb(MUTED) })
                            .truncate()
                            .child(room.name.clone()),
                    )
                    .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(meta))
                    .into_any_element(),
            };
            let renaming_this = matches!(editing, Some(NameTarget::Room(j)) if j == i);
            let act = |id: String, label: &'static str| {
                crate::ui::base_button(SharedString::from(id))
                    .accessibility_label(label)
                    .line_height(gpui::phi())
                    .when(!confirming && !renaming_this, |el| {
                        el.opacity(0.0)
                            .group_hover(group.clone(), |s| s.opacity(1.0))
                            .focus_visible(|s| keyboard_focus(s.opacity(1.0).text_color(rgb(TEXT))))
                    })
                    .flex_none()
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .text_size(px(T_XS))
                    .text_color(rgb(DIM))
                    .cursor_pointer()
                    .child(div().text_size(px(T_XS)).child(label))
            };
            let actions = div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(2.0))
                .when(renaming_this, |el| {
                    el.child(
                        act(format!("room-save-{i}"), "Save")
                            .when_some(self.house_ui.name_save_focus.as_ref(), |button, focus| button.track_focus(focus))
                            .on_click(cx.listener(|this, _, _, cx| {
                                crate::kit_gate::record_intent("house_ui.rs:3");
                                this.commit_name(cx)
                            })),
                    )
                })
                .when(!renaming_this && !confirming, |el| {
                    el.child(act(format!("room-rename-{i}"), "Rename").on_click(cx.listener(move |this, _, window, cx| {
                        crate::kit_gate::record_intent("house_ui.rs:4");
                        this.begin_name(NameTarget::Room(i), window, cx)
                    })))
                    .child(act(format!("room-dup-{i}"), "Duplicate").on_click(cx.listener(move |this, _, _, cx| {
                        crate::kit_gate::record_intent("house_ui.rs:5");
                        this.duplicate_room(i, cx)
                    })))
                    .when(!only_one, |el| {
                        el.child(act(format!("room-del-{i}"), "Delete").on_click(cx.listener(move |this, _, window, cx| {
                            crate::kit_gate::record_intent("house_ui.rs:6");
                            {
                                this.house_ui.confirm_delete = Some(i);
                                this.restore_name_focus(window, cx);
                                cx.notify();
                            }
                        })))
                    })
                })
                .when(confirming, |el| {
                    el.child(act(format!("room-keep-{i}"), "Keep").on_click(cx.listener(|this, _, window, cx| {
                        crate::kit_gate::record_intent("house_ui.rs:7");
                        {
                            this.house_ui.confirm_delete = None;
                            this.restore_name_focus(window, cx);
                            cx.notify();
                        }
                    })))
                    .child(
                        crate::ui::base_button(SharedString::from(format!("room-del-yes-{i}")))
                            .accessibility_label("Delete room")
                            .line_height(gpui::phi())
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .bg(rgb(0x3a1d17))
                            .text_size(px(T_XS))
                            .text_color(rgb(0xffb4a2))
                            .cursor_pointer()
                            .child(div().text_size(px(T_XS)).child("Delete room"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                crate::kit_gate::record_intent("house_ui.rs:8");
                                {
                                    this.house_ui.confirm_delete = None;
                                    this.restore_name_focus(window, cx);
                                    this.delete_room(i, cx);
                                }
                            })),
                    )
                });
            list = list.child(
                div()
                    .id(SharedString::from(format!("room-row-{i}")))
                    .group(group)
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(10.0))
                    .when(active, |el| el.bg(rgb(CARD_HI)))
                    .when(!active, |el| el.cursor_pointer().hover(|s| s.bg(rgb(CARD))))
                    .child(dot(if active { rgb(ACCENT).into() } else { rgb(LINE).into() }, 6.0))
                    .child(name_cell)
                    .child(actions),
            );
        }
        let f = self.motions.sample("rooms-sheet", crate::motion::pop(true));
        sheet_frame()
            .id("rooms-sheet")
            .opacity(f.target().alpha())
            .top(px(62.0 + f.target().y_px()))
            .left(px(64.0))
            .w(px(360.0))
            .child(sheet_title("Rooms", "Every room in this house. The agent can build and switch them too."))
            .child(list)
            .child(div().h(px(1.0)).bg(rgb(LINE_SOFT)).mx(px(4.0)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .px(px(4.0))
                    .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child("Start a furnished room"))
                    .child(div().flex().flex_wrap().gap(px(5.0)).children(crate::presets::PRESETS.iter().map(|(key, label)| {
                        let key: &'static str = key;
                        crate::ui::base_button(SharedString::from(format!("preset-{key}")))
                            .h(px(28.0))
                            .accessibility_label(*label)
                            .line_height(gpui::phi())
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded_full()
                            .bg(rgb(CARD))
                            .text_size(px(T_XS))
                            .text_color(rgb(MUTED))
                            .cursor_pointer()
                            .child(div().text_size(px(T_XS)).child(*label))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                crate::kit_gate::record_intent("house_ui.rs:9");
                                {
                                    this.close_sheet(cx);
                                    this.add_preset_room(key, cx);
                                }
                            }))
                    }))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        crate::ui::base_button("room-new")
                            .accessibility_label("New room")
                            .line_height(gpui::phi())
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(9.0))
                            .text_size(px(T_SM))
                            .text_color(rgb(ACCENT))
                            .cursor_pointer()
                            .child(div().text_size(px(T_SM)).child("+ New room"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                crate::kit_gate::record_intent("house_ui.rs:10");
                                {
                                    let i = this.add_room(None, cx);
                                    this.house_ui.sheet = Sheet::Rooms;
                                    this.begin_name(NameTarget::Room(i), window, cx);
                                }
                            })),
                    )
                    .child(
                        crate::ui::base_button("rooms-plan")
                            .accessibility_label("Import plan")
                            .line_height(gpui::phi())
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(9.0))
                            .text_size(px(T_SM))
                            .text_color(rgb(DIM))
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(TEXT)))
                            .child("Import plan")
                            .on_click(cx.listener(|this, _, _, cx| {
                                crate::kit_gate::record_intent("house_ui.rs:11");
                                {
                                    this.close_sheet(cx);
                                    this.pick_plan(cx);
                                }
                            })),
                    )
                    .child(
                        crate::ui::base_button("rooms-house")
                            .accessibility_label("Whole house")
                            .line_height(gpui::phi())
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(9.0))
                            .text_size(px(T_SM))
                            .text_color(rgb(DIM))
                            .cursor_pointer()
                            .child(div().text_size(px(T_SM)).child("Whole house"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                crate::kit_gate::record_intent("house_ui.rs:12");
                                this.enter_house_view(cx)
                            })),
                    )
                    .child(
                        crate::ui::base_button("rooms-history")
                            .accessibility_label("History")
                            .line_height(gpui::phi())
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(9.0))
                            .text_size(px(T_SM))
                            .text_color(rgb(DIM))
                            .cursor_pointer()
                            .child(div().text_size(px(T_SM)).child("History"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                crate::kit_gate::record_intent("house_ui.rs:13");
                                this.open_sheet(Sheet::History, cx)
                            })),
                    ),
            )
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .into_any_element()
    }

    pub fn history_sheet(&self, cx: &mut Context<Self>) -> AnyElement {
        let now = house::now();
        let latest = self.history.latest().map(|r| r.id);
        let naming = self.house_ui.editing == Some(NameTarget::Version);
        let mut list = div().flex().flex_col().gap(px(1.0));
        for rev in self.history.revisions.iter().rev().take(80) {
            let id = rev.id;
            let current = Some(id) == latest;
            let group: SharedString = format!("rev-{id}").into();
            let (tint, who) = match rev.source.as_str() {
                "agent" => (rgb(ACCENT), "Agent"),
                "restore" => (rgb(COOL), "Restore"),
                "named" => (rgb(ACCENT_HI), "Saved"),
                "start" => (rgb(DIM), "Start"),
                _ => (rgb(MUTED), "You"),
            };
            let mut meta = format!("{} · {}", house::when(rev.at, now), who);
            if rev.rooms > 1 {
                meta.push_str(&format!(" · {}", rev.room));
            }
            list = list.child(
                div()
                    .id(SharedString::from(format!("rev-row-{id}")))
                    .group(group.clone())
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(9.0))
                    .when(current, |el| el.bg(rgb(CARD_HI)))
                    .when(!current, |el| el.hover(|s| s.bg(rgb(CARD))))
                    .child(dot(tint.into(), 6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(T_SM))
                                    .text_color(if rev.pinned { rgb(ACCENT_HI) } else { rgb(TEXT) })
                                    .truncate()
                                    .child(rev.label.clone()),
                            )
                            .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(meta)),
                    )
                    .when(current, |el| el.child(div().flex_none().text_size(px(T_XS)).text_color(rgb(DIM)).child("Current")))
                    .when(!current, |el| {
                        el.child(
                            crate::ui::base_button(SharedString::from(format!("rev-restore-{id}")))
                                .accessibility_label(format!("Restore {}", rev.label))
                                .line_height(gpui::phi())
                                .flex_none()
                                .px(px(9.0))
                                .py(px(3.0))
                                .rounded(px(6.0))
                                .bg(rgb(ACCENT_SOFT))
                                .text_size(px(T_XS))
                                .text_color(rgb(ACCENT))
                                .cursor_pointer()
                                .opacity(0.0)
                                .group_hover(group, |s| s.opacity(1.0))
                                .focus_visible(|s| keyboard_focus(s.opacity(1.0).text_color(rgb(TEXT))))
                                .child(div().text_size(px(T_XS)).child("Restore"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    crate::kit_gate::record_intent("house_ui.rs:14");
                                    this.restore_revision(id, cx)
                                })),
                        )
                    }),
            );
        }
        if self.history.revisions.is_empty() {
            list = list.child(body("Nothing yet. Every change lands here, so you can always go back."));
        }
        let count = self.history.revisions.len();
        let input = self.house_ui.input.clone();
        let f = self.motions.sample("history-sheet", crate::motion::pop(true));
        sheet_frame()
            .id("history-sheet")
            .opacity(f.target().alpha())
            .top(px(62.0 + f.target().y_px()))
            .right(px(16.0))
            .w(px(380.0))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(12.0))
                    .child(sheet_title("History", "Every change is kept. Restore any of them; restoring is undoable too."))
                    .child(
                        crate::ui::base_button("history-close")
                            .accessibility_label("Close history")
                            .line_height(gpui::phi())
                            .flex_none()
                            .px(px(6.0))
                            .text_size(px(T_LG))
                            .text_color(rgb(DIM))
                            .cursor_pointer()
                            .child(icon("close", 15.0, rgb(MUTED)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                crate::kit_gate::record_intent("house_ui.rs:15");
                                this.close_sheet(cx)
                            })),
                    ),
            )
            .child(match (naming, input) {
                (true, Some(inp)) => div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(9.0))
                            .bg(rgb(BG))
                            .child(name_editor(&inp, "Version name")),
                    )
                    .child(
                        button("version-save", "Save", Variant::Primary)
                            .when_some(self.house_ui.name_save_focus.as_ref(), |button, focus| button.track_focus(focus))
                            .flex_none()
                            .on_click(cx.listener(|this, _, _, cx| {
                                crate::kit_gate::record_intent("house_ui.rs:16");
                                this.commit_name(cx)
                            })),
                    )
                    .into_any_element(),
                _ => div()
                    .flex()
                    .gap(px(8.0))
                    .child(button("version-new", "Save this version", Variant::Secondary).flex_1().on_click(cx.listener(
                        |this, _, window, cx| {
                            crate::kit_gate::record_intent("house_ui.rs:17");
                            this.begin_name(NameTarget::Version, window, cx)
                        },
                    )))
                    .into_any_element(),
            })
            .child(scroll_area(
                "history-scroll-kit",
                &self.history_scroll,
                div()
                    .id("history-scroll")
                    .role(gpui::Role::ScrollView)
                    .aria_label("Saved versions")
                    .test_support()
                    .track_scroll(&self.history_scroll)
                    .max_h(px((self.win.y - 280.0).max(200.0)))
                    .overflow_y_scroll()
                    .child(list),
            ))
            .child(div().h(px(1.0)).bg(rgb(LINE_SOFT)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(T_XS))
                            .text_color(rgb(DIM))
                            .child(format!("{count} {} on this PC", if count == 1 { "version" } else { "versions" })),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(4.0))
                            .child(link("house-export", "Export").on_click(cx.listener(|this, _, _, cx| {
                                crate::kit_gate::record_intent("house_ui.rs:18");
                                this.export_house(cx)
                            })))
                            .child(link("house-import", "Import").on_click(cx.listener(|this, _, _, cx| {
                                crate::kit_gate::record_intent("house_ui.rs:19");
                                this.import_house(cx)
                            }))),
                    ),
            )
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .into_any_element()
    }

    /// The new room fades in from the background colour with its name.
    pub fn room_fade(&self, window: &mut Window) -> Option<AnyElement> {
        let t = self.room_switched.elapsed();
        if t >= FADE {
            return None;
        }
        window.request_animation_frame();
        let k = t.as_secs_f32() / FADE.as_secs_f32();
        let ease = 1.0 - (1.0 - k).powi(3);
        let veil = (1.0 - ease) * 0.92;
        let label = (1.0 - ((k - 0.35) / 0.65).clamp(0.0, 1.0)).min((k / 0.15).min(1.0));
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(gpui::hsla(0.07, 0.12, 0.045, veil))
                .flex()
                .items_center()
                .justify_center()
                .child(div().font_family(TITLE_FONT).text_size(px(40.0)).text_color(rgb(TEXT)).opacity(label).child(self.home.name.clone()))
                .into_any_element(),
        )
    }
}

fn sheet_frame() -> gpui::Div {
    div()
        .absolute()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .p(px(14.0))
        .rounded(px(14.0))
        .bg(glass(0.97))
        .border_1()
        .border_color(rgb(LINE_SOFT))
        .shadow(soft_shadow())
}

fn sheet_title(title: &'static str, hint: &'static str) -> gpui::Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(3.0))
        .px(px(4.0))
        .child(div().font_family(TITLE_FONT).text_size(px(24.0)).text_color(rgb(TEXT)).child(title))
        .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).line_height(px(15.0)).child(hint))
}

fn link(id: &'static str, label: &'static str) -> gpui_kit::base::Button {
    crate::ui::base_button(id)
        .accessibility_label(label)
        .line_height(gpui::phi())
        .px(px(8.0))
        .py(px(4.0))
        .rounded(px(7.0))
        .text_size(px(T_XS))
        .text_color(rgb(MUTED))
        .cursor_pointer()
        .child(div().text_size(px(T_XS)).child(label))
}

fn fmt(v: f32) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{}", v.round() as i32)
    } else {
        format!("{v:.1}")
    }
}

fn sanitize(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' }).collect();
    if t.trim().is_empty() {
        "My home".into()
    } else {
        t.trim().to_string()
    }
}

fn dirs_documents() -> PathBuf {
    std::env::var("USERPROFILE").map(|p| PathBuf::from(p).join("Documents")).unwrap_or_else(|_| PathBuf::from("."))
}

fn name_editor(input: &Entity<InputState>, label: &'static str) -> Input {
    let input = Input::new(input)
        .aria_label(label)
        .appearance(false)
        .bordered(false)
        .px(px(0.0))
        .py(px(0.0))
        .text_size(px(13.0))
        .line_height(px(20.0));
    // Input::h is an inherent multiline-only option. Set the actual frame
    // style explicitly so the single-line field retains the original 20px.
    gpui::Styled::h(input, px(20.0))
}
